//! The call's shared board is a canvas editor, not a second drawing engine.

use std::{
	cell::RefCell,
	collections::{BTreeMap, BTreeSet},
	rc::Rc,
	sync::Arc,
};

use serde_json::{Value, json};
use stencil_canvas::{
	editor::{Command, Editor, Picture, SvgPicture},
	model::{
		Align, Arrow, Asset, AssetId, Bind, Change, Color, Curve, Form, Geo, Head, Heads, Id, Image,
		Kind, Label, Look, Meta, Op, Paper, Shape, Snapshot, Stroke, Swatch, Terminal, Text,
		TextStyle, VAlign, ZIndex,
	},
	view::{CanvasEvent, CanvasView, Options, SHEET},
};
use stencil_diagram_view::figure::{self, Palette, PaletteVars};
use stencil_kit::Theme;
use stencil_math::DVec2;
use stencil_media::{Options as SvgOptions, Svg, SvgFonts};
use stencil_ui::{Document, EventKind, NodeId, Sheet, Tag, css::Scheme, sheet};

use crate::view::{ShellMode, Tern, canvas, defer};

/// Not a session pane, nor the image annotator's reserved key.
pub(in crate::view) const KEY: u64 = u64::MAX - 5;

const PHONE: Sheet = sheet!("../../../styles/canvas-phone.css");

/// Release only transient UI belonging to this canvas before its call ends.
pub(super) fn closing(app: &mut Tern) {
	if let Some(board) = app.call.as_ref().and_then(|call| call.board.as_ref()) {
		let mut state = board.state.borrow_mut();
		state.closed = true;
		state.held = None;
		for item in state.items.values_mut() {
			item.pending = None;
		}
	}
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
	closed:    bool,
	image_seq: u64,
	active:    Option<Arc<ImageRequest>>,
	/// Canvas gestures retain original shapes, including their asset ids.
	/// Hold delivery and collection until all contacts have settled.
	pointers:  BTreeSet<u32>,
	held:      Option<(Arc<ImageRequest>, PreparedImage)>,
	/// Only assets introduced by this board, never the person's uploads.
	assets:    BTreeSet<AssetId>,
	/// Inherited SVG colors, including before this canvas first paints.
	palette:   Palette,
}

struct Item {
	source:        Value,
	/// Last agent-written shapes, not the person's edited versions.
	parts:         BTreeMap<String, Shape>,
	image:         Option<(ImageSource, Asset)>,
	/// The newest source replaces queued work, not the image on screen.
	pending:       Option<Arc<ImageRequest>>,
	/// A failed recolor is tried only once in each host palette.
	theme_attempt: Option<Palette>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ImageSource {
	kind:    String,
	source:  Arc<str>,
	palette: Option<Palette>,
}

impl ImageSource {
	fn matches(&self, source: &Value, palette: Palette) -> bool {
		self.kind == text(source, "kind")
			&& self.source.as_ref() == text(source, "source")
			&& self.palette == svg_palette(source, palette)
	}

	fn same_source(&self, other: &Self) -> bool {
		self.kind == other.kind && self.source == other.source
	}
}

struct ImageRequest {
	serial:  u64,
	id:      String,
	root:    Id,
	input:   ImageSource,
	/// Recolor the last successful frame without replacing queued source.
	retheme: bool,
}

impl Item {
	fn queue_image(&mut self, id: &str, serial: &mut u64, palette: Palette) {
		if !matches!(text(&self.source, "kind"), "svg" | "mermaid" | "image")
			|| matches!(text(&self.source, "source"), "" | "camera")
			|| self
				.image
				.as_ref()
				.is_some_and(|(input, _)| input.matches(&self.source, palette))
		{
			self.pending = None;
			return;
		}
		if self
			.pending
			.as_ref()
			.is_some_and(|request| request.input.matches(&self.source, palette))
		{
			return;
		}
		*serial += 1;
		self.pending = Some(Arc::new(ImageRequest {
			serial:  *serial,
			id:      id.to_owned(),
			root:    self.parts["root"].id,
			input:   ImageSource {
				kind:    text(&self.source, "kind").to_owned(),
				source:  Arc::from(text(&self.source, "source")),
				palette: svg_palette(&self.source, palette),
			},
			retheme: false,
		}));
	}

	fn image_alive(&self, doc: &stencil_canvas::doc::Doc) -> bool {
		doc.shape(self.parts["root"].id).is_some()
			&& self
				.parts
				.get("image")
				.is_none_or(|image| doc.shape(image.id).is_some())
	}
}

impl State {
	fn set_palette(&mut self, palette: Palette) {
		if self.closed || self.palette == palette {
			return;
		}
		self.palette = palette;
		for (id, item) in &mut self.items {
			item.theme_attempt = None;
			item.queue_image(id, &mut self.image_seq, palette);
		}
	}

	fn accepts_image(&self, request: &ImageRequest) -> bool {
		!self.closed
			&& request
				.input
				.palette
				.is_none_or(|palette| palette == self.palette)
			&& self
				.active
				.as_ref()
				.is_some_and(|active| active.serial == request.serial)
			&& self.items.get(&request.id).is_some_and(|item| {
				item.parts["root"].id == request.root
					&& if request.retheme {
						item.image.as_ref().is_some_and(|(input, _)| {
							input.same_source(&request.input) && input.palette != request.input.palette
						})
					} else {
						item.pending.as_ref().is_some_and(|pending| {
							pending.serial >= request.serial && pending.input.kind == request.input.kind
						})
					}
			})
	}

	fn take_image(&mut self, doc: &stencil_canvas::doc::Doc) -> Option<Arc<ImageRequest>> {
		if self.closed || self.active.is_some() || !self.pointers.is_empty() {
			return None;
		}
		for item in self.items.values_mut() {
			if !item.image_alive(doc) {
				item.pending = None;
			}
		}
		// Recolor the visible frame first, even when a newer partial source
		// cannot parse yet. Its source is already retained by the shown image;
		// there is still only one active job and one newest queued frame.
		let palette = self.palette;
		let refresh = self.items.iter_mut().find_map(|(id, item)| {
			if !item.image_alive(doc) || item.theme_attempt == Some(palette) {
				return None;
			}
			let (input, _) = item.image.as_ref()?;
			if input.palette.is_none_or(|shown| shown == palette) {
				return None;
			}
			item.theme_attempt = Some(palette);
			self.image_seq += 1;
			let mut input = input.clone();
			input.palette = Some(palette);
			Some(Arc::new(ImageRequest {
				serial: self.image_seq,
				id: id.clone(),
				root: item.parts["root"].id,
				input,
				retheme: true,
			}))
		});
		let request = refresh.or_else(|| {
			self
				.items
				.values()
				.filter_map(|item| item.pending.as_ref())
				.min_by_key(|request| request.serial)
				.cloned()
		})?;
		self.active = Some(Arc::clone(&request));
		Some(request)
	}

	fn pointer(&mut self, kind: EventKind, id: u32) {
		match kind {
			EventKind::PointerDown => {
				self.pointers.insert(id);
			},
			EventKind::PointerUp | EventKind::PointerCancel => {
				self.pointers.remove(&id);
			},
			EventKind::LostPointerCapture => self.pointers.clear(),
			_ => {},
		}
	}

	fn hold_image(
		&mut self,
		request: Arc<ImageRequest>,
		image: PreparedImage,
	) -> Option<PreparedImage> {
		if self.pointers.is_empty() {
			Some(image)
		} else {
			self.held = Some((request, image));
			None
		}
	}

	fn take_held(&mut self) -> Option<(Arc<ImageRequest>, PreparedImage)> {
		if self.pointers.is_empty() {
			self.held.take()
		} else {
			None
		}
	}

	fn finish_image(&mut self, request: &ImageRequest) {
		if self
			.active
			.as_ref()
			.is_none_or(|active| active.serial != request.serial)
		{
			return;
		}
		self.active = None;
		if let Some(item) = self.items.get_mut(&request.id)
			&& item.pending.as_ref().is_some_and(|pending| {
				pending.serial == request.serial
					|| item
						.image
						.as_ref()
						.is_some_and(|(input, _)| *input == pending.input)
			}) {
			item.pending = None;
		}
	}
}

/// Uploads and literal SVG colors keep their original pixels.
fn svg_palette(source: &Value, palette: Palette) -> Option<Palette> {
	let svg = text(source, "source");
	(text(source, "kind") == "svg"
		&& (svg.contains("var(")
			|| svg
				.as_bytes()
				.array_windows::<12>()
				.any(|w| w.eq_ignore_ascii_case(b"currentcolor"))))
	.then_some(palette)
}

/// Native theme colors before inherited figure variables are available.
/// Never let an early dark-board frame inherit the SVG renderer's black.
fn native_palette(dark: bool) -> Palette {
	let diagram = if dark {
		stencil_diagram::Theme::DARK
	} else {
		stencil_diagram::Theme::LIGHT
	};
	let canvas = stencil_canvas::theme::Theme::new(dark);
	let ink = |at: usize| canvas.ink(Color::Swatch(Swatch::ALL[at])).to_rgba8();
	Palette([
		diagram.fg,
		diagram.muted,
		diagram.surface,
		diagram.border,
		diagram.accent,
		ink(4),
		ink(3),
		ink(1),
		ink(9),
		ink(4),
		ink(1),
		ink(8),
		ink(6),
		ink(10),
	])
}

fn host_palette(ui: &mut Document, root: NodeId) -> Palette {
	// The root already has its new tint. Descendants still have the old
	// Theme context until the next structural render.
	let dark = Theme::current(ui) == Theme::Dark;
	ui.resolve_pending_styles(root);
	let style = &ui.node(root).style().computed;
	if (style.scheme() == Scheme::Dark) == dark && style.var_color("--fig-fg").is_some() {
		PaletteVars::default().read(style)
	} else {
		native_palette(dark)
	}
}

/// Both complete and partial frames inherit the same palette, without
/// baking an opaque page into their background or rewriting literal colors.
fn parse_svg(source: &str, fonts: &SvgFonts, palette: Option<Palette>) -> Option<SvgPicture> {
	let parse = |source: &str| {
		Svg::parse_with(source.as_bytes(), SvgOptions {
			font_family: "sans-serif".to_owned(),
			properties: palette.map_or_else(Vec::new, |palette| palette.properties()),
			typesetter: Some(fonts.typesetter()),
			..SvgOptions::default()
		})
		.ok()
	};
	let svg = parse(source).or_else(|| figure::repair(source).and_then(|source| parse(&source)))?;
	SvgPicture::from_svg(svg)
}

enum PreparedImage {
	Asset(Asset),
	Svg(SvgPicture),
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
		let palette = host_palette(ui, view.root());
		let state = Rc::new(RefCell::new(State { next: 1, palette, ..State::default() }));
		for kind in [
			EventKind::PointerDown,
			EventKind::PointerUp,
			EventKind::PointerCancel,
			EventKind::LostPointerCapture,
		] {
			let board = Self { view: view.clone(), state: Rc::clone(&state) };
			ui.on_capture_event(view.surface(), kind, move |ui, event| {
				board
					.state
					.borrow_mut()
					.pointer(event.kind, event.pointer.id);
				if event.kind != EventKind::PointerDown {
					let board = Self { view: board.view.clone(), state: Rc::clone(&board.state) };
					// Capture runs before the canvas commits/cancels the final
					// gesture sample. Deliver only after that dispatch finishes.
					ui.after_for(root, 0.0, move |ui| board.resume_images(ui));
				}
			});
		}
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

	/// Called after the host applies its final theme and tint, also while
	/// hidden. Existing image ids and hand edits survive the new pixels.
	pub(super) fn theme_changed(&self, ui: &mut Document) {
		let palette = host_palette(ui, self.view.root());
		self.state.borrow_mut().set_palette(palette);
		self.image(ui);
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
		if state.closed {
			return;
		}
		let palette = state.palette;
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
					source:        Value::Null,
					parts:         BTreeMap::from([(String::from("root"), shape)]),
					image:         None,
					pending:       None,
					theme_attempt: None,
				});
			}
		}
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
			let State { items, next, image_seq, assets, .. } = &mut *state;
			let item = items.get_mut(id).expect("allocated scene item");
			// Arrows can acquire a newly arrived target without a source edit.
			if item.source == *source && text(source, "kind") != "arrow" {
				continue;
			}
			let first = item.source.is_null();
			let parts = convert(source, item, &bindings, next);
			if let Some((_, asset)) = &item.image
				&& doc.asset(asset.id).is_none()
				&& parts
					.values()
					.any(|shape| matches!(&shape.kind, Kind::Image(image) if image.asset == asset.id))
			{
				assets.insert(asset.id);
				ops.push(Op::PutAsset(asset.clone()));
			}
			reconcile(doc, &item.parts, &parts, first, &mut ops);
			item.parts = parts;
			item.source = source.clone();
			item.queue_image(id, image_seq, palette);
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
		self.collect_assets(ui);
		self.image(ui);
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

	/// Like chat figures: one preparation in flight, only the newest queued
	/// source, and the last successful drawing stays visible. Parsing/text
	/// layout and PNG encoding run off the UI thread; only GPU readback is
	/// queued on the document, at most once per board.
	fn image(&self, ui: &mut Document) {
		let Some(request) = self.state.borrow_mut().take_image(self.view.editor().doc()) else {
			return;
		};
		let fonts = SvgFonts::of(&mut ui.fonts);
		let registrations = (request.input.kind == "mermaid").then(|| ui.fonts.registrations());
		let dark = Theme::current(ui) == Theme::Dark;
		let (tx, rx) = flume::bounded(1);
		let board = Self { view: self.view.clone(), state: Rc::clone(&self.state) };
		let answer = Arc::clone(&request);
		let wake =
			ui.receive(self.view.root(), rx, move |ui, result: Result<PreparedImage, String>| {
				if !board.accepts_image(&answer) {
					board.finish_image(ui, &answer);
					return;
				}
				match result {
					Ok(image) => board.prepared_image(ui, Arc::clone(&answer), image),
					Err(error) => {
						board.image_error(ui, &answer, &error);
						board.finish_image(ui, &answer);
					},
				}
			});
		stencil_thread::pool(stencil_thread::Qos::User).spawn(move || {
			let result = (|| {
				if request.input.kind == "image"
					&& let Some(asset) = Asset::from_data_url(&request.input.source)
				{
					return Ok(PreparedImage::Asset(asset));
				}
				let markup = if let Some(registrations) = registrations {
					let fonts = stencil_diagram::Fonts::from_registrations(&registrations);
					let theme = if dark {
						stencil_diagram::Theme::DARK
					} else {
						stencil_diagram::Theme::LIGHT
					};
					Some(
						stencil_diagram::render(&request.input.source, &theme, &fonts)
							.map_err(|error| error.to_string())?
							.svg,
					)
				} else {
					None
				};
				let source = markup.as_deref().unwrap_or(&request.input.source);
				let svg = if request.input.kind == "svg" {
					parse_svg(source, &fonts, request.input.palette)
				} else {
					SvgPicture::parse(source, &fonts)
				};
				svg.map(PreparedImage::Svg)
					.ok_or_else(|| String::from("This image could not be read."))
			})();
			let _ = tx.send(result);
			wake.wake();
		});
	}

	fn prepared_image(&self, ui: &mut Document, request: Arc<ImageRequest>, image: PreparedImage) {
		if !self.accepts_image(&request) {
			self.finish_image(ui, &request);
			return;
		}
		let image = self
			.state
			.borrow_mut()
			.hold_image(Arc::clone(&request), image);
		match image {
			Some(PreparedImage::Asset(asset)) => {
				self.land_image(ui, &request, asset);
				self.finish_image(ui, &request);
			},
			Some(PreparedImage::Svg(svg)) => self.svg(ui, request, svg),
			None => {},
		}
	}

	fn resume_images(&self, ui: &mut Document) {
		let held = self.state.borrow_mut().take_held();
		if let Some((request, image)) = held {
			self.prepared_image(ui, request, image);
		}
		self.collect_assets(ui);
		self.image(ui);
	}

	fn accepts_image(&self, request: &ImageRequest) -> bool {
		let state = self.state.borrow();
		state.accepts_image(request)
			&& state
				.items
				.get(&request.id)
				.is_some_and(|item| item.image_alive(self.view.editor().doc()))
	}

	fn finish_image(&self, ui: &mut Document, request: &ImageRequest) {
		self.state.borrow_mut().finish_image(request);
		self.image(ui);
	}

	fn svg(&self, ui: &mut Document, request: Arc<ImageRequest>, svg: SvgPicture) {
		let mut picture = stencil_ui::picture::Picture::new(svg.svg, svg.pixels);
		if let Some(palette) = request.input.palette {
			picture.current_color = palette.fg().rgb();
		}
		let board = Self { view: self.view.clone(), state: Rc::clone(&self.state) };
		ui.picture_for(self.view.root(), picture, move |ui, pixels| {
			if !board.accepts_image(&request) {
				board.finish_image(ui, &request);
				return;
			}
			let Some(pixels) = pixels else {
				board.image_error(ui, &request, "This image could not be drawn.");
				board.finish_image(ui, &request);
				return;
			};
			let (tx, rx) = flume::bounded(1);
			let wake = ui.receive(board.view.root(), rx, move |ui, asset| {
				if let Some(asset) = asset {
					board.prepared_image(ui, Arc::clone(&request), PreparedImage::Asset(asset));
				} else {
					if board.accepts_image(&request) {
						board.image_error(ui, &request, "This image could not be drawn.");
					}
					board.finish_image(ui, &request);
				}
			});
			stencil_thread::pool(stencil_thread::Qos::User).spawn(move || {
				let asset = Picture::drawn(pixels, svg.size).and_then(|p| Asset::image(p.bytes));
				let _ = tx.send(asset);
				wake.wake();
			});
		});
	}

	fn land_image(&self, ui: &mut Document, request: &ImageRequest, asset: Asset) {
		let editor = self.view.editor();
		let empty = editor.doc().paint_order().is_empty();
		let ops = image_change(&mut self.state.borrow_mut(), editor.doc(), request, asset);
		drop(editor);
		if !ops.is_empty() {
			self.view.receive(ui, &Change { ops });
		}
		self.collect_assets(ui);
		if empty {
			self.fit(ui);
		}
	}

	/// Removing unused content ids also lets the canvas release its decoded
	/// image slots. Local undo/redo and hand-made copies still own their
	/// assets, even after the agent replaces or removes the original.
	fn collect_assets(&self, ui: &mut Document) {
		let editor = self.view.editor();
		let mut state = self.state.borrow_mut();
		if !state.pointers.is_empty() {
			return;
		}
		let ops = unused_assets(&mut state.assets, &editor);
		drop(state);
		drop(editor);
		if !ops.is_empty() {
			self.view.receive(ui, &Change { ops });
		}
	}

	fn image_error(&self, ui: &mut Document, request: &ImageRequest, error: &str) {
		let mut state = self.state.borrow_mut();
		let State { items, next, .. } = &mut *state;
		let Some(item) = items.get_mut(&request.id).filter(|item| {
			item.image.is_none()
				&& item
					.pending
					.as_ref()
					.is_some_and(|pending| pending.serial == request.serial)
		}) else {
			return;
		};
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

fn image_change(
	state: &mut State,
	doc: &stencil_canvas::doc::Doc,
	request: &ImageRequest,
	asset: Asset,
) -> Vec<Op> {
	if !state.accepts_image(request)
		|| !state.pointers.is_empty()
		|| state
			.items
			.get(&request.id)
			.is_none_or(|item| !item.image_alive(doc))
	{
		return Vec::new();
	}
	let roots = targets(state);
	if doc.asset(asset.id).is_none() {
		state.assets.insert(asset.id);
	}
	let State { items, next, .. } = state;
	let item = items.get_mut(&request.id).expect("current image item");
	item.image = Some((request.input.clone(), asset.clone()));
	let parts = convert(&item.source, item, &roots, next);
	let mut ops = if doc.asset(asset.id).is_none() {
		vec![Op::PutAsset(asset)]
	} else {
		Vec::new()
	};
	reconcile(doc, &item.parts, &parts, false, &mut ops);
	item.parts = parts;
	let roots = targets(state);
	let State { items, next, .. } = state;
	for item in items
		.values_mut()
		.filter(|item| text(&item.source, "kind") == "arrow")
	{
		let parts = convert(&item.source, item, &roots, next);
		reconcile(doc, &item.parts, &parts, false, &mut ops);
		item.parts = parts;
	}
	ops
}

fn unused_assets(owned: &mut BTreeSet<AssetId>, editor: &Editor) -> Vec<Op> {
	if owned.is_empty() {
		return Vec::new();
	}
	let mut used: BTreeSet<_> = editor
		.doc()
		.records()
		.shapes()
		.filter_map(|shape| {
			if let Kind::Image(image) = &shape.kind {
				Some(image.asset)
			} else {
				None
			}
		})
		.collect();
	if owned.is_subset(&used) {
		return Vec::new();
	}
	for entry in editor
		.history()
		.undoable()
		.chain(editor.history().redoable())
	{
		for write in entry.writes() {
			if let stencil_canvas::doc::Write::Shape(before, after) = write {
				for shape in before.into_iter().chain(after) {
					if let Kind::Image(image) = &shape.kind {
						used.insert(image.asset);
					}
				}
			}
		}
	}
	let mut ops = Vec::new();
	owned.retain(|id| {
		if used.contains(id) {
			true
		} else {
			if editor.doc().asset(*id).is_some() {
				ops.push(Op::RemoveAsset(*id));
			}
			false
		}
	});
	ops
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
			if matches!(text(source, "source"), "" | "camera") {
				let label = if label.is_empty() && text(source, "source") == "camera" {
					"Camera"
				} else {
					label
				};
				put("frame", 0.0, 0.0, geo(Form::Rect, w, h, label, None));
			} else if let Some((_, asset)) = &old.image {
				put("image", 0.0, 0.0, Kind::Image(Image { asset: asset.id, w, h, crop: None }));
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

	fn image_board() -> (State, Editor) {
		let root = Shape::new(Id(1), ZIndex::first(), Kind::Group);
		let item = Item {
			source:        json!({ "id": "drawing", "kind": "svg", "source": "first",
				"x": 10, "y": 20, "w": 320, "h": 180 }),
			parts:         BTreeMap::from([(String::from("root"), root.clone())]),
			image:         None,
			pending:       None,
			theme_attempt: None,
		};
		let state = State {
			items: BTreeMap::from([(String::from("drawing"), item)]),
			next: 2,
			palette: native_palette(false),
			..State::default()
		};
		let editor = Editor::new(Snapshot { shapes: vec![root], ..Snapshot::default() }, 91);
		(state, editor)
	}

	fn queue(state: &mut State, source: &str) {
		let State { items, image_seq, palette, .. } = state;
		let item = items.get_mut("drawing").unwrap();
		item.source["source"] = json!(source);
		item.queue_image("drawing", image_seq, *palette);
	}

	fn asset(serial: u128) -> Asset {
		// The reconciliation owns encoded bytes, not their decoding.
		Asset {
			id:     AssetId(serial),
			mime:   String::from("image/png"),
			width:  320,
			height: 180,
			bytes:  Arc::from(serial.to_le_bytes()),
		}
	}

	fn land(state: &mut State, editor: &mut Editor, request: &ImageRequest, asset: Asset) {
		let ops = image_change(state, editor.doc(), request, asset);
		editor.receive(&Change { ops });
		let ops = unused_assets(&mut state.assets, editor);
		editor.receive(&Change { ops });
		state.finish_image(request);
	}

	#[test]
	fn sequential_svg_frames_replace_one_image_without_asset_or_undo_growth() {
		let (mut state, mut editor) = image_board();
		let mut image = None;
		for serial in 1..=128 {
			queue(&mut state, &format!("frame {serial}"));
			let request = state.take_image(editor.doc()).unwrap();
			land(&mut state, &mut editor, &request, asset(serial));
			let id = state.items["drawing"].parts["image"].id;
			assert_eq!(*image.get_or_insert(id), id);
			assert_eq!(editor.doc().paint_order(), &[id]);
			assert_eq!(editor.doc().records().shapes().len(), 2);
			assert_eq!(editor.doc().records().assets().len(), 1);
			assert_eq!(state.assets.len(), 1);
			assert!(!editor.history().can_undo(), "frames are not a person's undo steps");
			let Kind::Image(frame) = &editor.doc().shape(id).unwrap().kind else {
				panic!("the same native image survives every frame");
			};
			assert_eq!(frame.asset, AssetId(serial));
			assert_eq!((frame.w, frame.h), (320.0, 180.0));
		}
	}

	#[test]
	fn newest_queued_source_wins_without_starving_live_frames() {
		let (mut state, mut editor) = image_board();
		queue(&mut state, "first");
		let first = state.take_image(editor.doc()).unwrap();
		let mut queued = Vec::new();
		for serial in 2..=128 {
			queue(&mut state, &format!("frame {serial}"));
			queued.push(Arc::downgrade(state.items["drawing"].pending.as_ref().unwrap()));
			assert!(state.take_image(editor.doc()).is_none(), "one expensive job at a time");
		}
		assert!(
			queued[..queued.len() - 1]
				.iter()
				.all(|old| old.upgrade().is_none()),
			"superseded source buffers are released, not cached as a stream history"
		);
		land(&mut state, &mut editor, &first, asset(1));
		assert_eq!(editor.doc().paint_order().len(), 1, "an in-flight frame still appears");
		let newest = state.take_image(editor.doc()).unwrap();
		assert_eq!(newest.input.source.as_ref(), "frame 128");
		land(&mut state, &mut editor, &newest, asset(128));
		assert!(
			image_change(&mut state, editor.doc(), &first, asset(1)).is_empty(),
			"a retired result cannot replace completion"
		);
		assert!(state.take_image(editor.doc()).is_none());
	}

	#[test]
	fn theme_changes_recolor_in_place_before_delivering_the_newest_pending_frame() {
		let (mut state, mut editor) = image_board();
		let first_source =
			r#"<svg viewBox="0 0 10 10"><path stroke="currentColor" d="M0 0L10 10"/></svg>"#;
		queue(&mut state, first_source);
		let first = state.take_image(editor.doc()).unwrap();
		land(&mut state, &mut editor, &first, asset(1));
		let id = state.items["drawing"].parts["image"].id;
		let mut moved = editor.doc().shape(id).unwrap().clone();
		moved.x = 240.0;
		editor.receive(&Change::from(Op::Put(moved)));
		queue(&mut state, "<svg viewBox=\"0 0 10 10\"><path stroke=\"var(--fg)\"");
		let old_theme = state.take_image(editor.doc()).unwrap();
		state.set_palette(native_palette(true));
		queue(&mut state, "<svg viewBox=\"0 0 10 10\"><circle fill=\"var(--accent)\"");
		let pending = Arc::clone(state.items["drawing"].pending.as_ref().unwrap());
		assert!(image_change(&mut state, editor.doc(), &old_theme, asset(2)).is_empty());
		state.finish_image(&old_theme);
		let refresh = state.take_image(editor.doc()).unwrap();
		assert!(refresh.retheme);
		assert_eq!(refresh.input.source.as_ref(), first_source);
		land(&mut state, &mut editor, &refresh, asset(3));
		assert_eq!(state.items["drawing"].parts["image"].id, id);
		assert_eq!(editor.doc().shape(id).unwrap().x, 240.0);
		assert!(matches!(&editor.doc().shape(id).unwrap().kind,
			Kind::Image(image) if image.asset == AssetId(3)));
		let newest = state.take_image(editor.doc()).unwrap();
		assert!(Arc::ptr_eq(&newest, &pending), "recoloring never replaces queued source");
		land(&mut state, &mut editor, &newest, asset(4));
		assert!(state.take_image(editor.doc()).is_none());
		assert_eq!(editor.doc().records().assets().len(), 1);
		assert!(!editor.history().can_undo());
	}

	#[test]
	fn recoloring_a_completed_frame_coalesces_its_queued_duplicate() {
		let (mut state, mut editor) = image_board();
		queue(&mut state, "<svg><path stroke=\"currentColor\"/></svg>");
		let first = state.take_image(editor.doc()).unwrap();
		land(&mut state, &mut editor, &first, asset(1));
		state.set_palette(native_palette(true));
		let refresh = state.take_image(editor.doc()).unwrap();
		land(&mut state, &mut editor, &refresh, asset(2));
		assert!(state.take_image(editor.doc()).is_none(), "the finished frame is drawn once");
		let id = state.items["drawing"].parts["image"].id;
		assert!(matches!(&editor.doc().shape(id).unwrap().kind,
			Kind::Image(image) if image.asset == AssetId(2)));
		assert_eq!(editor.doc().records().assets().len(), 1);
	}

	#[test]
	fn theme_changes_leave_literal_colors_and_uploads_untouched() {
		for (kind, source) in [
			("svg", r##"<svg viewBox="0 0 10 10"><path stroke="#000" d="M0 0L10 10"/></svg>"##),
			("image", "data:image/svg+xml;base64,currentColor"),
		] {
			let (mut state, mut editor) = image_board();
			state.items.get_mut("drawing").unwrap().source["kind"] = json!(kind);
			queue(&mut state, source);
			let first = state.take_image(editor.doc()).unwrap();
			land(&mut state, &mut editor, &first, asset(1));
			state.set_palette(native_palette(true));
			assert!(state.take_image(editor.doc()).is_none());
			assert_eq!(editor.doc().records().assets().len(), 1);
			let id = state.items["drawing"].parts["image"].id;
			assert!(matches!(&editor.doc().shape(id).unwrap().kind,
				Kind::Image(image) if image.asset == AssetId(1)));
		}
	}

	#[test]
	fn a_failed_recolor_does_not_starve_pending_frames_or_retry_forever() {
		let (mut state, mut editor) = image_board();
		queue(&mut state, "<svg><path stroke=\"currentColor\"/></svg>");
		let first = state.take_image(editor.doc()).unwrap();
		land(&mut state, &mut editor, &first, asset(1));
		queue(&mut state, "<svg><circle fill=\"var(--fg)\"/></svg>");
		state.set_palette(native_palette(true));
		let refresh = state.take_image(editor.doc()).unwrap();
		assert!(refresh.retheme);
		state.finish_image(&refresh);
		let newest = state.take_image(editor.doc()).unwrap();
		assert!(!newest.retheme);
		state.finish_image(&newest);
		assert!(state.take_image(editor.doc()).is_none());
		state.set_palette(native_palette(false));
		state.set_palette(native_palette(true));
		assert!(state.take_image(editor.doc()).unwrap().retheme, "a later switch can retry");
	}

	#[test]
	fn late_image_results_cannot_revive_removed_replaced_or_closed_items() {
		let (mut state, editor) = image_board();
		queue(&mut state, "first");
		let request = state.take_image(editor.doc()).unwrap();
		let item = state.items.remove("drawing").unwrap();
		assert!(image_change(&mut state, editor.doc(), &request, asset(1)).is_empty());
		state.items.insert(String::from("drawing"), item);
		state
			.items
			.get_mut("drawing")
			.unwrap()
			.parts
			.get_mut("root")
			.unwrap()
			.id = Id(99);
		assert!(image_change(&mut state, editor.doc(), &request, asset(1)).is_empty());
		state
			.items
			.get_mut("drawing")
			.unwrap()
			.parts
			.get_mut("root")
			.unwrap()
			.id = Id(1);
		state.closed = true;
		assert!(image_change(&mut state, editor.doc(), &request, asset(1)).is_empty());
		state.finish_image(&request);
		assert!(state.take_image(editor.doc()).is_none());
	}

	#[test]
	fn reverting_to_a_shown_source_cancels_a_different_inflight_source() {
		let (mut state, mut editor) = image_board();
		queue(&mut state, "first");
		let first = state.take_image(editor.doc()).unwrap();
		land(&mut state, &mut editor, &first, asset(1));
		queue(&mut state, "second");
		let second = state.take_image(editor.doc()).unwrap();
		queue(&mut state, "first");
		assert!(image_change(&mut state, editor.doc(), &second, asset(2)).is_empty());
		state.finish_image(&second);
		assert!(state.take_image(editor.doc()).is_none());
		let id = state.items["drawing"].parts["image"].id;
		assert!(matches!(&editor.doc().shape(id).unwrap().kind,
			Kind::Image(image) if image.asset == AssetId(1)));
	}

	#[test]
	fn live_frames_preserve_hand_placement_crop_and_deletions() {
		let (mut state, mut editor) = image_board();
		queue(&mut state, "first");
		let first = state.take_image(editor.doc()).unwrap();
		land(&mut state, &mut editor, &first, asset(1));
		let id = state.items["drawing"].parts["image"].id;
		let root = state.items["drawing"].parts["root"].id;
		let mut group = editor.doc().shape(root).unwrap().clone();
		group.x = 200.0;
		group.y = 150.0;
		editor.receive(&Change::from(Op::Put(group.clone())));
		let mut moved = editor.doc().shape(id).unwrap().clone();
		moved.x = 90.0;
		moved.y = 70.0;
		let Kind::Image(image) = &mut moved.kind else {
			unreachable!()
		};
		image.w = 640.0;
		image.crop = Some(stencil_canvas::model::Crop { x: 5.0, y: 10.0, w: 100.0, h: 80.0 });
		// Receive is sufficient here: reconciliation consults actual shapes,
		// not an event or a separate "user edited" flag.
		editor.receive(&Change::from(Op::Put(moved.clone())));
		queue(&mut state, "second");
		let second = state.take_image(editor.doc()).unwrap();
		land(&mut state, &mut editor, &second, asset(2));
		let frame = editor.doc().shape(id).unwrap();
		assert_eq!((frame.x, frame.y), (moved.x, moved.y));
		assert_eq!(editor.doc().shape(root), Some(&group));
		assert!(matches!(&frame.kind, Kind::Image(image)
		if image.w == 640.0 && image.h == 180.0 && image.asset == AssetId(2)
			&& image.crop == Some(stencil_canvas::model::Crop {
				x: 5.0, y: 10.0, w: 100.0, h: 80.0
			})));

		queue(&mut state, "third");
		let third = state.take_image(editor.doc()).unwrap();
		editor.receive(&Change::from(Op::Remove(id)));
		assert!(image_change(&mut state, editor.doc(), &third, asset(3)).is_empty());
		state.finish_image(&third);
		queue(&mut state, "fourth");
		assert!(state.take_image(editor.doc()).is_none());
		assert!(editor.doc().shape(id).is_none());

		// A root deleted before the very first image lands is also final.
		let (mut state, mut editor) = image_board();
		queue(&mut state, "first");
		let request = state.take_image(editor.doc()).unwrap();
		editor.receive(&Change::from(Op::Remove(Id(1))));
		assert!(image_change(&mut state, editor.doc(), &request, asset(4)).is_empty());
		assert!(editor.doc().paint_order().is_empty());
	}

	#[test]
	fn frames_wait_for_the_last_contact_and_canceled_capture_without_losing_the_move() {
		for release in [EventKind::PointerUp, EventKind::PointerCancel, EventKind::LostPointerCapture]
		{
			let (mut state, mut editor) = image_board();
			queue(&mut state, "first");
			let first = state.take_image(editor.doc()).unwrap();
			land(&mut state, &mut editor, &first, asset(1));
			let id = state.items["drawing"].parts["image"].id;
			let mut captured = editor.doc().shape(id).unwrap().clone();
			queue(&mut state, "second");
			let second = state.take_image(editor.doc()).unwrap();
			state.pointer(EventKind::PointerDown, 7);
			state.pointer(EventKind::PointerDown, 8);
			assert!(
				state
					.hold_image(Arc::clone(&second), PreparedImage::Asset(asset(2)))
					.is_none()
			);
			assert!(state.take_held().is_none());
			assert!(image_change(&mut state, editor.doc(), &second, asset(2)).is_empty());
			captured.x = 140.0;
			editor.receive(&Change::from(Op::Put(captured)));
			state.pointer(EventKind::PointerUp, 7);
			assert!(state.take_held().is_none(), "a second contact still owns captured shapes");
			state.pointer(release, 8);
			let (request, PreparedImage::Asset(frame)) = state.take_held().unwrap() else {
				unreachable!()
			};
			land(&mut state, &mut editor, &request, frame);
			let image = editor.doc().shape(id).unwrap();
			assert_eq!(image.x, 140.0);
			assert!(matches!(&image.kind, Kind::Image(image) if image.asset == AssetId(2)));
			assert_eq!(editor.doc().records().assets().len(), 1);
		}
	}

	#[test]
	fn removing_an_image_releases_only_assets_the_board_introduced() {
		for uploaded in [false, true] {
			let (mut state, mut editor) = image_board();
			if uploaded {
				editor.receive(&Change::from(Op::PutAsset(asset(1))));
			}
			queue(&mut state, "first");
			let request = state.take_image(editor.doc()).unwrap();
			land(&mut state, &mut editor, &request, asset(1));
			let item = state.items.remove("drawing").unwrap();
			editor.receive(&Change {
				ops: item
					.parts
					.values()
					.map(|shape| Op::Remove(shape.id))
					.collect(),
			});
			let ops = unused_assets(&mut state.assets, &editor);
			editor.receive(&Change { ops });
			assert!(state.assets.is_empty());
			assert_eq!(
				editor.doc().asset(AssetId(1)).is_some(),
				uploaded,
				"removing agent content must not garbage-collect an existing user upload"
			);
		}
	}

	#[test]
	fn replaced_assets_stay_with_hand_copies_and_undo_redo() {
		let (mut state, mut editor) = image_board();
		queue(&mut state, "first");
		let first = state.take_image(editor.doc()).unwrap();
		land(&mut state, &mut editor, &first, asset(1));
		let id = state.items["drawing"].parts["image"].id;
		let mut copy = editor.doc().shape(id).unwrap().clone();
		copy.id = Id(99);
		copy.parent = None;
		editor.receive(&Change::from(Op::Put(copy.clone())));
		queue(&mut state, "second");
		let second = state.take_image(editor.doc()).unwrap();
		land(&mut state, &mut editor, &second, asset(2));
		assert!(editor.doc().asset(AssetId(1)).is_some(), "a hand copy still shows it");

		// A real local deletion records the copy in undo history.
		editor.select(&[copy.id]);
		editor.run(Command::Delete);
		let ops = unused_assets(&mut state.assets, &editor);
		editor.receive(&Change { ops });
		assert!(editor.doc().shape(copy.id).is_none());
		assert!(editor.doc().asset(AssetId(1)).is_some(), "undo still needs its pixels");
		editor.run(Command::Undo);
		assert_eq!(editor.doc().shape(copy.id), Some(&copy));
		let ops = unused_assets(&mut state.assets, &editor);
		editor.receive(&Change { ops });
		assert!(editor.doc().asset(AssetId(1)).is_some(), "redo still owns its image");
	}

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
