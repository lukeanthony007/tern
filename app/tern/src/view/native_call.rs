//! Style's opt-in, local Linux call launcher. Nothing is written to the PTY.

use super::Tern;

/// Only Style's locally hosted Linux panes can offer the call action.
pub(super) fn available(pane: u64) -> bool {
	#[cfg(all(target_os = "linux", hosts))]
	{
		use crate::session::hosts;
		hosts::on_this_machine(hosts::host_of(pane)) && linux::launcher().is_some()
	}
	#[cfg(not(all(target_os = "linux", hosts)))]
	{
		let _ = pane;
		false
	}
}

/// Resolve the real foreground group and run the call without blocking the UI.
pub(super) fn start(app: &mut Tern, pane: u64) {
	#[cfg(all(target_os = "linux", hosts))]
	{
		linux::start(app, pane);
	}
	#[cfg(not(all(target_os = "linux", hosts)))]
	let _ = (app, pane);
}

#[cfg(all(target_os = "linux", hosts))]
mod linux {
	use std::{
		path::PathBuf,
		process::{Command, Stdio},
		sync::LazyLock,
	};

	use super::{Tern, available};
	use crate::session::hosts;

	pub(super) struct Launcher {
		bun:    PathBuf,
		script: PathBuf,
	}

	impl Launcher {
		fn configured(bun: Option<PathBuf>, script: Option<PathBuf>) -> Option<Self> {
			let (bun, script) = (bun?, script?);
			(bun.is_absolute()
				&& script.is_absolute()
				&& script.extension().is_some_and(|e| e == "ts"))
			.then_some(Self { bun, script })
		}

		fn run(&self, pane: u64, group: u32) -> Result<(), String> {
			let output = Command::new(&self.bun)
				.arg(&self.script)
				.arg(pane.to_string())
				.arg(group.to_string())
				.stdin(Stdio::null())
				.stdout(Stdio::null())
				.stderr(Stdio::piped())
				.output()
				.map_err(|error| error.to_string())?;
			if output.status.success() {
				return Ok(());
			}
			let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
			Err(if stderr.is_empty() {
				format!("Style call exited with {}", output.status)
			} else {
				stderr
			})
		}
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

	pub(super) fn start(app: &mut Tern, pane: u64) {
		if !available(pane) {
			return;
		}
		let Some(launcher) = launcher() else {
			return;
		};
		let Some(client) = app.session.screen_client(hosts::LOCAL).cloned() else {
			failed(&mut app.ui, "The local terminal daemon is not connected.");
			return;
		};
		let pane = hosts::native(pane);
		let (tx, rx) = flume::bounded(1);
		let owner = app.ui.body();
		let wake = app.ui.receive(owner, rx, |ui, result: Result<(), String>| {
			if let Err(error) = result {
				failed(ui, &error);
			}
		});
		let spawned =
			stencil_thread::Builder::new("style-call", stencil_thread::Qos::User).spawn(move || {
				let result = client
					.process(pane)
					.map_err(|error| error.to_string())
					.and_then(|info| {
						let group = info
							.group
							.filter(|&group| group > 0)
							.filter(|_| info.foreground.is_some())
							.ok_or_else(|| "The terminal has no foreground process group.".to_owned())?;
						launcher.run(pane, group)
					});
				let _ = tx.send(result);
				wake.wake();
			});
		if let Err(error) = spawned {
			failed(&mut app.ui, &error.to_string());
		}
	}

	fn failed(ui: &mut stencil_ui::Document, error: &str) {
		tracing::warn!(%error, "could not start Style call");
		stencil_kit::toast_level(
			ui,
			stencil_kit::ToastLevel::Error,
			"Could not start Style call",
			error,
		);
	}

	#[cfg(test)]
	mod tests {
		use super::Launcher;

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
			assert!(
				Launcher::configured(Some("/usr/bin/bun".into()), Some("/style/call.ts".into()))
					.is_some()
			);
		}

		#[test]
		fn native_call_reports_nonzero_exit_but_accepts_success() {
			let launcher = |program: &str| {
				Launcher::configured(Some(program.into()), Some("/style/call.ts".into())).unwrap()
			};
			assert_eq!(launcher("/usr/bin/true").run(42, 123), Ok(()));
			let error = launcher("/usr/bin/false").run(42, 123).unwrap_err();
			assert!(error.contains("exit status: 1"), "{error}");
		}

		#[test]
		fn native_call_preserves_child_stderr() {
			let launcher = Launcher::configured(
				Some("/usr/bin/env".into()),
				Some("/dev/null/style-call.ts".into()),
			)
			.unwrap();
			let error = launcher.run(42, 123).unwrap_err();
			assert!(error.contains("/dev/null/style-call.ts"), "{error}");
			assert!(!error.starts_with("Style call exited"), "{error}");
		}

		#[test]
		fn native_call_reports_spawn_failures() {
			let launcher =
				Launcher::configured(Some("/dev/null/bun".into()), Some("/style/call.ts".into()))
					.unwrap();
			assert!(launcher.run(42, 123).is_err());
		}
	}
}
