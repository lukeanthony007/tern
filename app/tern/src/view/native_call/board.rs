//! The call's shared board is a canvas editor, not a second drawing engine.

use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use serde_json::{Value, json};
use stencil_canvas::{
	editor::{Command, Editor, Picture, SvgPicture},
	model::{
		Align, Arrow, Asset, Bind, Change, Color, Curve, Form, Geo, Head, Heads, Id, Image, Kind,
		Label, Look, Meta, Op, Paper, Shape, Snapshot, Stroke, Swatch, Terminal, Text, TextStyle,
		VAlign, ZIndex,
	},
	view::{CanvasEvent, CanvasView, Options, SHEET},
};
use stencil_kit::Theme;
use stencil_math::DVec2;
use stencil_media::SvgFonts;
use stencil_ui::{Document, NodeId, Sheet, Tag, sheet};

use crate::view::{ShellMode, Tern, canvas, defer};

/// Not a session pane, nor the image annotator's reserved key.
pub(in crate::view) const KEY: u64 = u64::MAX - 5;

const PHONE: Sheet = sheet!("../../../styles/canvas-phone.css");

/// Release only transient UI belonging to this canvas before its call ends.
pub(super) fn closing(app: &mut Tern) {
	canvas::close_host(app, KEY);
	if super::canvas(app).is_some_and(|view| view.holds_focus(&app.ui)) {
		app.ui.focus(app.stage.root());
	}
}

pub(super) struct Board {
	view:  CanvasView,
	state: Rc<RefCell<State>>,
}

#[derive(Default)]
struct State {
	items:     BTreeMap<String, Item>,
	next:      u64,
	revision:  u64,
	edit:      u64,
	touched:   BTreeMap<Id, u64>,
	selection: Value,
	focus:     Value,
	fitted:    bool,
}

struct Item {
	source:  Value,
	/// Last agent-written shapes, not the person's edited versions.
	parts:   BTreeMap<String, Shape>,
	image:   Option<(String, Asset)>,
	pending: Option<String>,
}

impl Board {
	pub(super) fn mount(app: &mut Tern, parent: NodeId) -> Self {
		let seed = canvas::seed(app, KEY);
		let ui = &mut app.ui;
		let root = ui.create(Tag::Div);
		ui.add_class(root, "nc-board");
		ui.append(parent, root);
		ui.attach_component_sheets(root, "tn-call-canvas", [&SHEET, &PHONE]);
		let editor = Editor::new(
			Snapshot { meta: Meta { look: Look::Clean, paper: Paper::None }, ..Snapshot::default() },
			seed,
		);
		let view = CanvasView::mount(ui, root, editor, Options { keys: false, chrome: true });
		let state = Rc::new(RefCell::new(State { next: 1, ..State::default() }));
		let edits = Rc::clone(&state);
		let drawing = view.clone();
		ui.on_action::<CanvasEvent>(root, move |ui, event| {
			if let CanvasEvent::Changed(changes) = event {
				let serial = {
					let mut state = edits.borrow_mut();
					state.edit += 1;
					state.fitted = true;
					let serial = state.edit;
					for change in changes {
						for op in &change.ops {
							if let Op::Put(Shape { id, .. }) | Op::Remove(id) = op {
								state.touched.insert(*id, serial);
							}
						}
					}
					serial
				};
				let edits = Rc::clone(&edits);
				let drawing = drawing.clone();
				// Text and pen samples settle into one bounded aside, not one
				// agent message per input event.
				ui.after_for(root, 180.0, move |ui| {
					let state = edits.borrow();
					if state.edit != serial {
						return;
					}
					let context = context(&drawing, &state);
					drop(state);
					let mounted = drawing.root();
					defer(ui, move |app| {
						if super::canvas(app).is_some_and(|view| view.root() == mounted) {
							super::board_changed(app, context);
						}
					});
				});
			} else {
				let event = event.clone();
				let mounted = drawing.root();
				defer(ui, move |app| {
					if super::canvas(app).is_some_and(|view| view.root() == mounted) {
						canvas::canvas_event(app, KEY, event);
					}
				});
			}
			true
		});
		ui.watch_context::<Theme>(view.root(), |ui, node| {
			if let Some(view) = CanvasView::from_node(ui, node) {
				view.refresh(ui);
			}
		});
		let measured = Self { view: view.clone(), state: Rc::clone(&state) };
		ui.observe_size(root, move |ui, _, _| measured.fit(ui));
		let board = Self { view, state };
		board.refresh(ui);
		board
	}

	pub(super) fn view(&self) -> &CanvasView {
		&self.view
	}

	pub(super) fn refresh(&self, ui: &mut Document) {
		let phone = ui
			.context::<ShellMode>(self.view.root())
			.is_some_and(|mode| mode.phone);
		self.view.set_phone(ui, phone);
		self.view.refresh(ui);
	}

	/// Reconciles agent snapshots by item and field. A repeated snapshot
	/// never redraws anything, and neither removes nor resets hand work.
	pub(super) fn scene(&self, ui: &mut Document, scene: &Value) {
		let Some(items) = scene.get("items").and_then(Value::as_array) else {
			return;
		};
		let mut state = self.state.borrow_mut();
		state.revision = scene.get("revision").and_then(Value::as_u64).unwrap_or(0);
		let editor = self.view.editor();
		let doc = editor.doc();
		let empty = doc.paint_order().is_empty();
		let mut ops = Vec::new();
		state.items.retain(|id, item| {
			if items
				.iter()
				.any(|v| v.get("id").and_then(Value::as_str) == Some(id))
			{
				return true;
			}
			// Removing an agent item must not take a person's edited child,
			// a child added by hand, or its group placement away with it.
			let untouched = item.parts.values().all(|s| doc.shape(s.id) == Some(s))
				&& item.parts.values().all(|s| {
					doc.children(Some(s.id))
						.iter()
						.all(|id| item.parts.values().any(|p| p.id == *id))
				});
			if untouched {
				ops.extend(item.parts.values().map(|s| Op::Remove(s.id)));
			}
			false
		});
		// Allocate every root before converting arrows that refer forward.
		for source in items {
			let Some(id) = source.get("id").and_then(Value::as_str) else {
				continue;
			};
			if !state.items.contains_key(id) {
				let shape = Shape::new(
					mint(&mut state.next),
					ZIndex::between(
						doc.children(None)
							.last()
							.and_then(|id| doc.shape(*id))
							.map(|s| &s.index),
						None,
					),
					Kind::Group,
				);
				state.items.insert(id.to_owned(), Item {
					source:  Value::Null,
					parts:   BTreeMap::from([(String::from("root"), shape)]),
					image:   None,
					pending: None,
				});
			}
		}
		let mut images = Vec::new();
		let mut bindings = BTreeMap::new();
		let mut bound = false;
		let ordered = items
			.iter()
			.filter(|s| text(s, "kind") != "arrow")
			.chain(items.iter().filter(|s| text(s, "kind") == "arrow"));
		for source in ordered {
			let Some(id) = source.get("id").and_then(Value::as_str) else {
				continue;
			};
			if text(source, "kind") == "arrow" && !bound {
				bindings = targets(&state);
				bound = true;
			}
			let State { items, next, .. } = &mut *state;
			let item = items.get_mut(id).expect("allocated scene item");
			// Arrows can acquire a newly arrived target without a source edit.
			if item.source == *source && text(source, "kind") != "arrow" {
				continue;
			}
			let first = item.source.is_null();
			let parts = convert(source, item, &bindings, next);
			reconcile(doc, &item.parts, &parts, first, &mut ops);
			item.parts = parts;
			item.source = source.clone();
			if matches!(text(source, "kind"), "svg" | "mermaid" | "image") {
				let source = text(source, "source");
				if !source.is_empty()
					&& source != "camera"
					&& item.image.as_ref().is_none_or(|(s, _)| s != source)
					&& item.pending.as_deref() != Some(source)
				{
					item.pending = Some(source.to_owned());
					images.push((
						id.to_owned(),
						text(&item.source, "kind").to_owned(),
						source.to_owned(),
					));
				}
			}
		}
		let selection = scene.get("selection").cloned().unwrap_or(Value::Null);
		let focus = scene.get("focus").cloned().unwrap_or(Value::Null);
		let selected = (selection != state.selection && selection.is_array()).then(|| {
			selection
				.as_array()
				.into_iter()
				.flatten()
				.filter_map(Value::as_str)
				.filter_map(|id| state.items.get(id).map(|item| item.parts["root"].id))
				.collect::<Vec<_>>()
		});
		let focused = (focus != state.focus)
			.then(|| {
				focus
					.as_str()
					.and_then(|id| state.items.get(id))
					.map(|item| item.parts["root"].id)
			})
			.flatten();
		state.selection = selection;
		state.focus = focus;
		drop(editor);
		drop(state);
		if !ops.is_empty() {
			self.view.receive(ui, &Change { ops });
		}
		if let Some(ids) = selected {
			self.view.edit(ui, |editor, _| editor.select(&ids));
		}
		if let Some(id) = focused {
			self.view.edit(ui, |editor, measure| {
				let previous = editor.selection().to_vec();
				editor.select(&[id]);
				editor.run_measured(Command::ZoomToSelection, measure);
				editor.select(&previous);
			});
		}
		for (id, kind, source) in images {
			self.image(ui, id, kind, source);
		}
		if empty {
			self.fit(ui);
		}
	}

	fn fit(&self, ui: &mut Document) {
		if self.state.borrow().fitted || self.view.editor().doc().paint_order().is_empty() {
			return;
		}
		let size = ui.content_size(self.view.surface());
		if size.w <= 0.0 || size.h <= 0.0 {
			return;
		}
		self.state.borrow_mut().fitted = true;
		self.view.sync_view(ui);
		self.view.run(ui, Command::ZoomToFit);
	}

	fn image(&self, ui: &mut Document, id: String, kind: String, source: String) {
		if kind == "image"
			&& let Some(asset) = Asset::from_data_url(&source)
		{
			self.land_image(ui, &id, &source, asset);
			return;
		}
		if kind == "mermaid" {
			let fonts = ui.fonts.registrations();
			let dark = ui.context::<Theme>(self.view.root()) == Some(&Theme::Dark);
			let theme = if dark {
				stencil_diagram::Theme::DARK
			} else {
				stencil_diagram::Theme::LIGHT
			};
			let (tx, rx) = flume::bounded(1);
			let board = Self { view: self.view.clone(), state: Rc::clone(&self.state) };
			let answer_id = id.clone();
			let answer_source = source.clone();
			let wake =
				ui.receive(
					self.view.root(),
					rx,
					move |ui, result: Result<String, String>| match result {
						Ok(svg) => board.svg(ui, answer_id.clone(), answer_source.clone(), &svg),
						Err(error) => board.image_error(ui, &answer_id, &answer_source, &error),
					},
				);
			let work_source = source.clone();
			if let Err(error) = stencil_thread::Builder::new("call-diagram", stencil_thread::Qos::User)
				.spawn(move || {
					let fonts = stencil_diagram::Fonts::from_registrations(&fonts);
					let result = stencil_diagram::render(&work_source, &theme, &fonts)
						.map(|diagram| diagram.svg)
						.map_err(|error| error.to_string());
					let _ = tx.send(result);
					wake.wake();
				}) {
				self.image_error(ui, &id, &source, &error.to_string());
			}
		} else {
			self.svg(ui, id, source.clone(), &source);
		}
	}

	fn svg(&self, ui: &mut Document, id: String, source: String, markup: &str) {
		if !self
			.state
			.borrow()
			.items
			.get(&id)
			.is_some_and(|item| text(&item.source, "source") == source)
		{
			return;
		}
		let Some(svg) = SvgPicture::parse(markup, &SvgFonts::of(&mut ui.fonts)) else {
			self.image_error(ui, &id, &source, "This image could not be read.");
			return;
		};
		let request = stencil_ui::picture::Picture::new(svg.svg, svg.pixels);
		let board = Self { view: self.view.clone(), state: Rc::clone(&self.state) };
		ui.picture_for(self.view.root(), request, move |ui, pixels| {
			if let Some(asset) = pixels
				.and_then(|p| Picture::drawn(p, svg.size))
				.and_then(|p| Asset::image(p.bytes))
			{
				board.land_image(ui, &id, &source, asset);
			} else {
				board.image_error(ui, &id, &source, "This image could not be drawn.");
			}
		});
	}

	fn land_image(&self, ui: &mut Document, id: &str, source: &str, asset: Asset) {
		let mut state = self.state.borrow_mut();
		let roots = targets(&state);
		let State { items, next, .. } = &mut *state;
		let Some(item) = items
			.get_mut(id)
			.filter(|i| text(&i.source, "source") == source)
		else {
			return;
		};
		let empty = self.view.editor().doc().paint_order().is_empty();
		item.image = Some((source.to_owned(), asset.clone()));
		item.pending = None;
		let parts = convert(&item.source, item, &roots, next);
		let mut ops = vec![Op::PutAsset(asset)];
		reconcile(self.view.editor().doc(), &item.parts, &parts, false, &mut ops);
		item.parts = parts;
		let roots = targets(&state);
		let State { items, next, .. } = &mut *state;
		for item in items
			.values_mut()
			.filter(|item| text(&item.source, "kind") == "arrow")
		{
			let parts = convert(&item.source, item, &roots, next);
			reconcile(self.view.editor().doc(), &item.parts, &parts, false, &mut ops);
			item.parts = parts;
		}
		drop(state);
		self.view.receive(ui, &Change { ops });
		if empty {
			self.fit(ui);
		}
	}

	fn image_error(&self, ui: &mut Document, id: &str, source: &str, error: &str) {
		let mut state = self.state.borrow_mut();
		let State { items, next, .. } = &mut *state;
		let Some(item) = items
			.get_mut(id)
			.filter(|i| text(&i.source, "source") == source)
		else {
			return;
		};
		item.pending = None;
		let root = item.parts["root"].id;
		let native_id = item
			.parts
			.get("image")
			.map_or_else(|| mint(next), |shape| shape.id);
		let mut shape = Shape::new(
			native_id,
			ZIndex::first(),
			Kind::Text(Text {
				text:     error.to_owned(),
				w:        number(&item.source, "w"),
				h:        number(&item.source, "h"),
				style:    TextStyle {
					size: 16.0,
					color: Color::Swatch(Swatch::RED),
					..TextStyle::default()
				},
				autosize: false,
			}),
		);
		shape.parent = Some(root);
		let mut ops = Vec::new();
		if let Some(old) = item.parts.get("image") {
			if let Some(current) = self.view.editor().doc().shape(old.id) {
				let merged = merge_shape(old, &shape, current);
				if &merged != current {
					ops.push(Op::Put(merged));
				}
			}
		} else {
			ops.push(Op::Put(shape.clone()));
		}
		item.parts.insert(String::from("image"), shape);
		drop(state);
		self.view.receive(ui, &Change { ops });
	}
}

struct Target {
	shape:   Option<Id>,
	center:  DVec2,
	size:    DVec2,
	ellipse: bool,
}

fn targets(state: &State) -> BTreeMap<String, Target> {
	state
		.items
		.iter()
		.filter(|(_, item)| text(&item.source, "kind") != "arrow")
		.map(|(id, item)| {
			let shape = ["shape", "frame", "body", "image"]
				.into_iter()
				.filter_map(|key| item.parts.get(key))
				.find(|shape| stencil_canvas::geom::can_bind(shape))
				.map(|shape| shape.id);
			let size = DVec2::new(number(&item.source, "w"), number(&item.source, "h"));
			(id.clone(), Target {
				shape,
				center: DVec2::new(number(&item.source, "x"), number(&item.source, "y")) + size * 0.5,
				size,
				ellipse: text(&item.source, "kind") == "ellipse",
			})
		})
		.collect()
}

fn mint(next: &mut u64) -> Id {
	let id = Id(*next);
	*next += 1;
	id
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
	v.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn number(v: &Value, key: &str) -> f64 {
	v.get(key).and_then(Value::as_f64).unwrap_or_default()
}

fn convert(
	source: &Value,
	old: &Item,
	roots: &BTreeMap<String, Target>,
	next: &mut u64,
) -> BTreeMap<String, Shape> {
	let (w, h) = (number(source, "w"), number(source, "h"));
	let kind = text(source, "kind");
	let color = Color::Swatch(match text(source, "tone") {
		"accent" => Swatch::VIOLET,
		"muted" => Swatch::MUTED,
		"success" => Swatch::GREEN,
		"warning" => Swatch::YELLOW,
		"error" => Swatch::RED,
		_ => Swatch::INK,
	});
	let style = TextStyle { size: 16.0, color, ..TextStyle::default() };
	let stroke = Stroke { color, ..Stroke::default() };
	let label = text(source, "label");
	let mut root = old.parts["root"].clone();
	root.x = number(source, "x");
	root.y = number(source, "y");
	let parent = root.id;
	let mut parts = BTreeMap::from([(String::from("root"), root)]);
	let mut index = ZIndex::first();
	let mut put = |key: &str, x: f64, y: f64, kind: Kind| {
		let id = old.parts.get(key).map_or_else(|| mint(next), |s| s.id);
		let mut shape = Shape::new(id, index.clone(), kind);
		index = ZIndex::between(Some(&index), None);
		shape.parent = Some(parent);
		shape.x = x;
		shape.y = y;
		parts.insert(key.to_owned(), shape);
	};
	let geo = |form, w, h, label: &str, fill| {
		Kind::Geo(Geo {
			form,
			w,
			h,
			stroke,
			fill,
			fill_style: Default::default(),
			label: Label { text: label.to_owned(), style },
			grown: DVec2::ZERO,
		})
	};
	match kind {
		"box" | "ellipse" => put(
			"shape",
			0.0,
			0.0,
			geo(
				if kind == "ellipse" {
					Form::Ellipse
				} else {
					Form::Rect
				},
				w,
				h,
				label,
				Some(Color::Swatch(Swatch::PALE)),
			),
		),
		"text" | "document" => put(
			"text",
			0.0,
			0.0,
			Kind::Text(Text {
				text: if kind == "document" && label.is_empty() {
					text(source, "source")
				} else {
					label
				}
				.to_owned(),
				w,
				h,
				style: TextStyle { align: Align::Start, valign: VAlign::Top, ..style },
				autosize: false,
			}),
		),
		"path" => {
			let mut points: Vec<DVec2> = source
				.get("points")
				.and_then(Value::as_array)
				.into_iter()
				.flatten()
				.filter_map(|v| Some(DVec2::new(v.get(0)?.as_f64()?, v.get(1)?.as_f64()?)))
				.map(|p| p - DVec2::new(number(source, "x"), number(source, "y")))
				.collect();
			if points.len() == 1 {
				points.push(points[0] + DVec2::new(0.1, 0.0));
			}
			if points.len() >= 2 {
				let closed = points.len() >= 3 && text(source, "id").starts_with("region-");
				put(
					"path",
					0.0,
					0.0,
					Kind::Curve(Curve {
						points,
						closed,
						stroke,
						fill: None,
						fill_style: Default::default(),
					}),
				);
			}
		},
		"arrow" => {
			let origin = DVec2::new(number(source, "x"), number(source, "y"));
			let end = |key: &str, other: &str, fallback| {
				let Some(target) = roots.get(text(source, key)) else {
					return Terminal { point: fallback, bind: None };
				};
				let toward = roots
					.get(text(source, other))
					.map_or(origin + fallback, |t| t.center);
				let delta = toward - target.center;
				let normalized = delta / (target.size.abs() * 0.5).max(DVec2::splat(0.01));
				let length = if target.ellipse {
					normalized.length()
				} else {
					normalized.abs().max_element()
				};
				let point = target.center + delta / length.max(1.0) - origin;
				Terminal {
					point,
					bind: target.shape.map(|target| Bind {
						target,
						anchor: DVec2::splat(0.5),
						precise: false,
					}),
				}
			};
			let points = source.get("points").and_then(Value::as_array);
			let point =
				|v: &Value| Some(DVec2::new(v.get(0)?.as_f64()?, v.get(1)?.as_f64()?) - origin);
			let start = points
				.and_then(|p| p.first())
				.and_then(point)
				.unwrap_or(DVec2::ZERO);
			let finish = points
				.and_then(|p| p.last())
				.and_then(point)
				.unwrap_or(DVec2::new(w, h));
			put(
				"arrow",
				0.0,
				0.0,
				Kind::Arrow(Arrow {
					start: end("from", "to", start),
					end: end("to", "from", finish),
					route: Default::default(),
					bend: None,
					waypoints: Vec::new(),
					stroke,
					heads: Heads { end: Head::Filled, ..Heads::default() },
					label: label.to_owned(),
					label_at: 0.5,
				}),
			);
		},
		"svg" | "mermaid" | "image" => {
			if let Some((source_text, asset)) = &old.image
				&& source_text == text(source, "source")
			{
				put("image", 0.0, 0.0, Kind::Image(Image { asset: asset.id, w, h, crop: None }));
			} else if matches!(text(source, "source"), "" | "camera") {
				let label = if label.is_empty() && text(source, "source") == "camera" {
					"Camera"
				} else {
					label
				};
				put("frame", 0.0, 0.0, geo(Form::Rect, w, h, label, None));
			} else if let Some(image) = old.parts.get("image") {
				parts.insert(String::from("image"), image.clone());
			}
		},
		"chart" => {
			put("frame", 0.0, 0.0, geo(Form::Rect, w, h, "", None));
			if !label.is_empty() {
				put(
					"title",
					12.0,
					8.0,
					Kind::Text(Text {
						text: label.to_owned(),
						w: w - 24.0,
						h: 24.0,
						style,
						autosize: false,
					}),
				);
			}
			if let Some(values) = source.get("values").and_then(Value::as_array) {
				let max = values
					.iter()
					.filter_map(Value::as_f64)
					.map(f64::abs)
					.fold(1e-9, f64::max);
				let bw = (w - 20.0) / values.len().max(1) as f64;
				let top = if label.is_empty() { 10.0 } else { 36.0 };
				for (i, v) in values.iter().enumerate() {
					let bh = v.as_f64().unwrap_or_default().abs() / max * (h - top - 10.0);
					put(
						&format!("bar:{i}"),
						10.0 + (i as f64 + 0.15) * bw,
						h - 10.0 - bh,
						geo(Form::Rect, bw * 0.7, bh.max(0.01), "", Some(color)),
					);
				}
			}
		},
		"choices" => {
			put("frame", 0.0, 0.0, geo(Form::Rect, w, h, "", None));
			let top = if label.is_empty() { 12.0 } else { 36.0 };
			if !label.is_empty() {
				put(
					"title",
					12.0,
					6.0,
					Kind::Text(Text {
						text: label.to_owned(),
						w: w - 24.0,
						h: 24.0,
						style,
						autosize: false,
					}),
				);
			}
			if let Some(options) = source.get("options").and_then(Value::as_array) {
				let rh = ((h - top) / options.len().max(1) as f64).min(40.0);
				for (i, option) in options.iter().filter_map(Value::as_str).enumerate() {
					let fill =
						(option == text(source, "selected")).then_some(Color::Swatch(Swatch::PALE));
					put(
						&format!("choice:{i}"),
						10.0,
						top + i as f64 * rh,
						geo(Form::Rect, w - 20.0, (rh - 6.0).max(1.0), option, fill),
					);
				}
			}
		},
		"slider" => {
			put("frame", 0.0, 0.0, geo(Form::Rect, w, h, label, None));
			put(
				"track",
				16.0,
				h - 25.0,
				geo(Form::Rect, w - 32.0, 6.0, "", Some(Color::Swatch(Swatch::PALE))),
			);
			put(
				"thumb",
				7.0 + (w - 32.0) * number(source, "value").clamp(0.0, 1.0),
				h - 31.0,
				geo(Form::Ellipse, 18.0, 18.0, "", Some(color)),
			);
		},
		"controller" => {
			put("body", 0.0, 0.0, geo(Form::Rect, w, h, label, None));
			for (key, x, y, form) in [
				("left-stick", w * 0.24, h * 0.44, Form::Ellipse),
				("right-stick", w * 0.64, h * 0.6, Form::Ellipse),
				("dpad", w * 0.36, h * 0.65, Form::Rect),
			] {
				put(key, x, y, geo(form, w * 0.12, w * 0.12, "", None));
			}
			for (i, (x, y)) in [(0.77, 0.47), (0.84, 0.34), (0.7, 0.34), (0.77, 0.21)]
				.into_iter()
				.enumerate()
			{
				put(
					&format!("button:{i}"),
					w * x,
					h * y,
					geo(
						Form::Ellipse,
						w * 0.06,
						w * 0.06,
						["A", "B", "X", "Y"][i],
						(source.get("button").and_then(Value::as_u64) == Some(i as u64))
							.then_some(Color::Swatch(Swatch::PALE)),
					),
				);
			}
		},
		_ => {},
	}
	parts
}

fn reconcile(
	doc: &stencil_canvas::doc::Doc,
	old: &BTreeMap<String, Shape>,
	next: &BTreeMap<String, Shape>,
	first: bool,
	ops: &mut Vec<Op>,
) {
	if !first
		&& old
			.get("root")
			.is_some_and(|root| doc.shape(root.id).is_none())
	{
		return;
	}
	for (key, before) in old {
		if !next.contains_key(key) && doc.shape(before.id) == Some(before) {
			ops.push(Op::Remove(before.id));
		}
	}
	for (key, after) in next {
		let Some(before) = old.get(key).filter(|_| !first) else {
			ops.push(Op::Put(after.clone()));
			continue;
		};
		if before == after {
			continue;
		}
		let Some(current) = doc.shape(before.id) else {
			continue;
		}; // A hand deletion stays deleted.
		let merged = merge_shape(before, after, current);
		if &merged != current {
			ops.push(Op::Put(merged));
		}
	}
}

fn merge_shape(before: &Shape, after: &Shape, current: &Shape) -> Shape {
	if current == before {
		return after.clone();
	}
	if std::mem::discriminant(&before.kind) != std::mem::discriminant(&after.kind) {
		return current.clone();
	}
	let before = serde_json::to_value(before).expect("canvas shape");
	let after = serde_json::to_value(after).expect("canvas shape");
	let current = serde_json::to_value(current).expect("canvas shape");
	serde_json::from_value(
		merge(Some(&before), Some(&after), Some(&current)).expect("shape survives"),
	)
	.expect("merged shape retains its kind")
}

fn merge(before: Option<&Value>, after: Option<&Value>, current: Option<&Value>) -> Option<Value> {
	if current == before {
		return after.cloned();
	}
	if after == before {
		return current.cloned();
	}
	if let (Some(Value::Object(before)), Some(Value::Object(after)), Some(Value::Object(current))) =
		(before, after, current)
	{
		let mut result = current.clone();
		for key in before.keys().chain(after.keys()) {
			match merge(before.get(key), after.get(key), current.get(key)) {
				Some(value) => {
					result.insert(key.clone(), value);
				},
				None => {
					result.remove(key);
				},
			}
		}
		Some(Value::Object(result))
	} else {
		current.cloned()
	}
}

fn context(view: &CanvasView, state: &State) -> Value {
	const LIMIT: usize = 32;
	// Leave room for the envelope under the spoken agent's 3500-char cap.
	const BYTES: usize = 3200;
	let editor = view.editor();
	let doc = editor.doc();
	let mut candidates = Vec::new();
	let mut gone = Vec::new();
	let mut known = BTreeMap::new();
	for (id, item) in &state.items {
		let serial = item
			.parts
			.values()
			.filter_map(|shape| state.touched.get(&shape.id))
			.max()
			.copied()
			.unwrap_or(0);
		for shape in item.parts.values() {
			known.insert(shape.id, shape);
		}
		let root = &item.parts["root"];
		if doc.shape(root.id).is_none() {
			gone.push((serial, id.clone()));
			continue;
		}
		let changed = item
			.parts
			.values()
			.any(|shape| doc.shape(shape.id) != Some(shape));
		if !changed {
			continue;
		}
		let bounds = doc.bounds(root.id);
		let mut summary = json!({ "id": id, "kind": text(&item.source, "kind"),
			"x": bounds.x, "y": bounds.y, "w": bounds.w, "h": bounds.h });
		let label: String = item
			.parts
			.values()
			.filter_map(|before| doc.shape(before.id).and_then(|shape| shape.kind.text()))
			.filter(|text| !text.is_empty())
			.flat_map(|text| text.chars().chain(std::iter::once('\n')))
			.take(240)
			.collect();
		if !label.is_empty() {
			summary["label"] = Value::String(label);
		}
		let deleted: Vec<_> = item
			.parts
			.iter()
			.filter(|(_, shape)| doc.shape(shape.id).is_none())
			.map(|(key, _)| key)
			.take(8)
			.collect();
		if !deleted.is_empty() {
			summary["removedParts"] = json!(deleted);
		}
		candidates.push((serial, summary));
	}
	for shape in doc.records().shapes() {
		if matches!(shape.kind, Kind::Group) || known.contains_key(&shape.id) {
			continue;
		}
		let bounds = doc.bounds(shape.id);
		let kind = match &shape.kind {
			Kind::Geo(_) => "shape",
			Kind::Arrow(_) => "arrow",
			Kind::Text(_) => "text",
			Kind::Image(_) => "image",
			Kind::Ink(_) => "ink",
			Kind::Line(_) => "line",
			Kind::Polygon(_) => "polygon",
			Kind::Curve(_) => "path",
			Kind::Group => "group",
		};
		let mut summary = json!({ "id": format!("hand:{}", shape.id), "kind": kind,
			"x": bounds.x, "y": bounds.y, "w": bounds.w, "h": bounds.h });
		if let Some(label) = shape.kind.text().filter(|text| !text.is_empty()) {
			summary["label"] = Value::String(label.chars().take(240).collect());
		}
		// A moved hand-made group changes the children's page positions too.
		let mut serial = state.touched.get(&shape.id).copied().unwrap_or(0);
		let mut parent = doc.parent(shape.id);
		while let Some(id) = parent {
			serial = serial.max(state.touched.get(&id).copied().unwrap_or(0));
			parent = doc.parent(id);
		}
		candidates.push((serial, summary));
	}
	for (&id, &serial) in &state.touched {
		if !known.contains_key(&id) && doc.shape(id).is_none() {
			gone.push((serial, format!("hand:{id}")));
		}
	}
	candidates.sort_by_key(|(serial, _)| *serial);
	gone.sort_by_key(|(serial, _)| *serial);
	let count = candidates.len() + gone.len();
	let mut budget = BYTES;
	let mut removed = Vec::new();
	for (_, id) in gone.into_iter().rev().take(LIMIT) {
		let bytes = serde_json::to_string(&id).expect("scene id").len() + 1;
		if bytes > budget {
			break;
		}
		budget -= bytes;
		removed.push(id);
	}
	let mut items = Vec::new();
	for (_, item) in candidates
		.into_iter()
		.rev()
		.take(LIMIT.saturating_sub(removed.len()))
	{
		let bytes = serde_json::to_string(&item).expect("canvas summary").len() + 1;
		if bytes > budget {
			break;
		}
		budget -= bytes;
		items.push(item);
	}
	items.reverse();
	removed.reverse();
	json!({ "source": "native-canvas", "revision": state.revision, "truncated": count > items.len() + removed.len(),
		"items": items, "removed": removed })
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn agent_relabels_without_moving_a_hand_moved_shape() {
		let before = Shape::new(
			Id(1),
			ZIndex::first(),
			Kind::Text(Text {
				text:     String::from("Old"),
				w:        100.0,
				h:        40.0,
				style:    TextStyle::default(),
				autosize: false,
			}),
		);
		let mut current = before.clone();
		current.x = 120.0;
		let mut after = before.clone();
		let Kind::Text(text) = &mut after.kind else {
			unreachable!()
		};
		text.text = String::from("New");
		let merged = merge_shape(&before, &after, &current);
		assert_eq!(merged.x, 120.0);
		assert_eq!(merged.kind.text(), Some("New"));
	}

	#[test]
	fn hand_deleted_item_does_not_return_when_agent_adds_a_child() {
		let root = Shape::new(Id(1), ZIndex::first(), Kind::Group);
		let old = BTreeMap::from([(String::from("root"), root.clone())]);
		let mut next = old.clone();
		let mut child = Shape::new(Id(2), ZIndex::first(), Kind::Group);
		child.parent = Some(root.id);
		next.insert(String::from("child"), child);
		let doc = stencil_canvas::doc::Doc::new(Snapshot::default());
		let mut ops = Vec::new();
		reconcile(&doc, &old, &next, false, &mut ops);
		assert!(ops.is_empty(), "A newer snapshot cannot resurrect a hand-deleted item");
	}

	#[test]
	fn overlapping_agent_text_does_not_replace_a_hand_edit() {
		let before = json!({ "label": "First", "x": 10 });
		let after = json!({ "label": "Agent", "x": 40 });
		let current = json!({ "label": "Person", "x": 10 });
		assert_eq!(
			merge(Some(&before), Some(&after), Some(&current)),
			Some(json!({ "label": "Person", "x": 40 }))
		);
	}
}
