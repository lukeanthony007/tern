//! The media worker inherits two private pipes. It never owns a visible window,
//! receives a terminal handle or decides which pane should get a command.
use std::{
	io::{BufRead as _, BufReader, Read as _, Write as _},
	path::PathBuf,
	process::{Command, Stdio},
	sync::LazyLock,
};

use serde_json::Value;
use stencil_encoding::base64::{Engine as _, STANDARD};
use stencil_thread::{Builder, Qos};
use stencil_ui::gfx;

use super::{Message, Tern};
use crate::session::hosts;

pub(super) struct Launcher {
	bun:    PathBuf,
	script: PathBuf,
}

impl Launcher {
	fn configured(bun: Option<PathBuf>, script: Option<PathBuf>) -> Option<Self> {
		let (bun, script) = (bun?, script?);
		(bun.is_absolute() && script.is_absolute() && script.extension().is_some_and(|e| e == "ts"))
			.then_some(Self { bun, script })
	}

	fn run(
		&self,
		pane: u64,
		group: u32,
		commands: flume::Receiver<Value>,
		send: impl Fn(Message) -> bool,
	) -> Result<(), String> {
		if commands.is_disconnected() {
			return Ok(());
		}
		let mut child = Command::new(&self.bun)
			.arg(&self.script)
			.arg(pane.to_string())
			.arg(group.to_string())
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::piped())
			.spawn()
			.map_err(|e| e.to_string())?;
		let mut stdin = child.stdin.take().expect("piped stdin");
		let stdout = child.stdout.take().expect("piped stdout");
		let mut stderr = child.stderr.take().expect("piped stderr");
		let errors = Builder::new("call-errors", Qos::Utility).spawn(move || {
			let mut bytes = Vec::new();
			let _ = stderr.by_ref().take(4096).read_to_end(&mut bytes);
			let _ = std::io::copy(&mut stderr, &mut std::io::sink());
			String::from_utf8_lossy(&bytes).trim().to_owned()
		});
		let input = Builder::new("call-controls", Qos::User).spawn(move || {
			// Losing the pane also closes stdin, including during startup.
			for value in commands {
				if writeln!(stdin, "{value}").is_err() || value["type"] == "end" {
					break;
				}
			}
		});
		if errors.is_err() || input.is_err() {
			let _ = child.kill();
			let _ = child.wait();
			return Err("Could not connect call controls".into());
		}
		let mut reader = BufReader::new(stdout);
		let mut line = Vec::new();
		loop {
			line.clear();
			match reader
				.by_ref()
				.take(2 * 1024 * 1024)
				.read_until(b'\n', &mut line)
			{
				Ok(0) => break,
				Ok(_) if line.last() == Some(&b'\n') => {},
				_ => {
					let _ = child.kill();
					break;
				},
			}
			let Ok(value) = serde_json::from_slice::<Value>(&line) else {
				continue;
			};
			let message = if value["type"] == "preview" {
				let Some(frame) = value["jpeg"].as_str().and_then(decode) else {
					continue;
				};
				Message::Frame(frame)
			} else {
				Message::Event(value)
			};
			if !send(message) {
				break;
			}
		}
		drop(reader);
		let status = child.wait().map_err(|e| e.to_string())?;
		if status.success() {
			return Ok(());
		}
		let error = errors.ok().and_then(|t| t.join().ok()).unwrap_or_default();
		Err(if error.is_empty() {
			format!("Style call exited with {status}")
		} else {
			error
		})
	}
}

fn decode(encoded: &str) -> Option<gfx::ImageData> {
	let bytes = STANDARD.decode(encoded).ok()?;
	let limits = stencil_image::Limits { side: 1280, pixels: 1280 * 720 };
	let image = limits.decode_premul(&bytes)?;
	Some(gfx::ImageData {
		width:  image.width,
		height: image.height,
		format: gfx::ImageFormat::Rgba8Premul,
		bytes:  image.pixels.iter().flat_map(|p| p.0).collect(),
	})
}

pub(super) fn launcher() -> Option<&'static Launcher> {
	static LAUNCHER: LazyLock<Option<Launcher>> = LazyLock::new(|| {
		Launcher::configured(
			std::env::var_os("STYLE_NATIVE_BUN").map(PathBuf::from),
			std::env::var_os("STYLE_NATIVE_CALL").map(PathBuf::from),
		)
	});
	LAUNCHER.as_ref()
}

pub(super) fn start(app: &mut Tern, pane: u64, launcher: &'static Launcher) -> Result<(), String> {
	let client = app
		.session
		.screen_client(hosts::LOCAL)
		.cloned()
		.ok_or("The local terminal daemon is not connected.")?;
	let (out, commands) = flume::bounded(64);
	let (tx, rx) = flume::bounded(8);
	super::mount(app, pane, out, rx)?;
	let wake = app.ui.work_wake();
	let pane = hosts::native(pane);
	Builder::new("style-call", Qos::User)
		.spawn(move || {
			let send = |message| {
				if tx.send(message).is_err() {
					return false;
				}
				wake.wake();
				true
			};
			let result = client
				.process(pane)
				.map_err(|e| e.to_string())
				.and_then(|info| {
					let group = info
						.group
						.filter(|&group| group > 0)
						.filter(|_| info.foreground.is_some())
						.ok_or_else(|| "The terminal has no foreground process group.".to_owned())?;
					launcher.run(pane, group, commands, &send)
				});
			send(Message::Ended(result));
		})
		.map(|_| ())
		.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
	use super::Launcher;

	fn launch(program: &str, path: &str) -> Result<(), String> {
		let (_tx, rx) = flume::bounded(1);
		Launcher::configured(Some(program.into()), Some(path.into()))
			.unwrap()
			.run(42, 123, rx, |_| true)
	}

	#[test]
	fn native_call_requires_absolute_bun_and_typescript_launcher() {
		for (bun, script) in [
			(None, Some("/style/call.ts")),
			(Some("/usr/bin/bun"), None),
			(Some("bun"), Some("/style/call.ts")),
			(Some("/usr/bin/bun"), Some("call.ts")),
			(Some("/usr/bin/bun"), Some("/style/call.js")),
			(Some(""), Some("")),
		] {
			assert!(Launcher::configured(bun.map(Into::into), script.map(Into::into)).is_none());
		}
	}
	#[test]
	fn native_call_reports_nonzero_exit_but_accepts_success() {
		assert_eq!(launch("/usr/bin/true", "/style/call.ts"), Ok(()));
		let error = launch("/usr/bin/false", "/style/call.ts").unwrap_err();
		assert!(error.contains("exit status: 1"), "{error}");
	}
	#[test]
	fn native_call_preserves_child_stderr() {
		let error = launch("/usr/bin/env", "/dev/null/style-call.ts").unwrap_err();
		assert!(error.contains("/dev/null/style-call.ts"), "{error}");
		assert!(!error.starts_with("Style call exited"), "{error}");
	}
	#[test]
	fn native_call_reports_spawn_failures() {
		assert!(launch("/dev/null/bun", "/style/call.ts").is_err());
	}
}
