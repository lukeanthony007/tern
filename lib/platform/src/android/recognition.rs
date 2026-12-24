//! One final Android speech recognition result, without partial transcripts.

use std::time::{Duration, Instant};

use jni::{
	Env, jni_sig, jni_str,
	objects::{JObject, JString},
};

/// Device recognition progress. No partial text or recorded audio is exposed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SpeechEvent {
	/// The microphone is ready for one utterance.
	Ready,
	/// Latest voice level while speaking, normalized to `0..=1` and coalesced.
	Hearing(f32),
	/// The utterance ended and its final transcript is being recognized.
	Processing,
}

/// Recognizes one utterance with Android's installed speech service.
///
/// Call only from a worker after an explicit user call action: this may show
/// Android's microphone permission dialog. The on-device service is preferred;
/// otherwise the system's default service is asked to prefer offline
/// recognition (that preference is not a guarantee that the default service
/// stays offline). This app stores no audio and never requests or reports
/// partial transcripts.
///
/// `report` runs on the caller's worker. Cancellation is checked between waits
/// of at most 50 ms and returns `Ok(None)`. Silence and no match also return
/// `Ok(None)` so a call may listen again. Permission denial, backgrounding,
/// missing services and engine/network failures return actionable errors.
///
/// Permission has 120 seconds, service readiness 12 seconds, initial silence
/// 8 seconds, speech 45 seconds and final processing 12 seconds. The speech cap
/// asks for the final result, not another utterance. A 200-second worker
/// deadline also bounds an unresponsive Java UI. Results exceeding 16,384
/// UTF-16 units fail instead of being truncated. Cleanup is posted to Android's
/// UI thread; a blocked UI or service may complete that cleanup later.
pub fn recognize_speech(
	cancelled: impl Fn() -> bool,
	mut report: impl FnMut(SpeechEvent),
) -> Result<Option<String>, String> {
	if cancelled() {
		return Ok(None);
	}
	let started = Instant::now();
	super::storage::with_activity(|env, activity| {
		let object = env
			.call_method(
				activity,
				jni_str!("recognizeSpeech"),
				jni_sig!("()Lso/stencil/platform/SpeechRecognition;"),
				&[],
			)?
			.l()?;
		let mut job = Recognition { env, object, closed: false };
		let result = job
			.wait(&cancelled, &mut report, started)
			.map_err(|error| format!("Android speech recognition bridge: {error}"))
			.and_then(|result| result);
		let cleanup = job.close();
		Ok(match (result, cleanup) {
			(Ok(text), Ok(())) => Ok(text),
			(Err(error), _) | (Ok(_), Err(error)) => Err(error),
		})
	})?
}

struct Recognition<'env, 'local> {
	env:    &'env mut Env<'local>,
	object: JObject<'local>,
	closed: bool,
}

impl Recognition<'_, '_> {
	fn wait(
		&mut self,
		cancelled: &impl Fn() -> bool,
		report: &mut impl FnMut(SpeechEvent),
		started: Instant,
	) -> jni::errors::Result<Result<Option<String>, String>> {
		loop {
			if cancelled() {
				return Ok(Ok(None));
			}
			if started.elapsed() >= Duration::from_secs(200) {
				return Ok(Err("Device speech recognition timed out; try calling again".into()));
			}
			let state = self
				.env
				.call_method(&self.object, jni_str!("awaitStep"), jni_sig!("()I"), &[])?
				.i()?;
			if cancelled() {
				return Ok(Ok(None));
			}
			match state {
				0 => {},
				2 => report(SpeechEvent::Ready),
				3 => {
					let level = self
						.env
						.call_method(&self.object, jni_str!("level"), jni_sig!("()F"), &[])?
						.f()?;
					report(SpeechEvent::Hearing(level));
				},
				4 => report(SpeechEvent::Processing),
				_ => {
					let method = if state == 1 {
						jni_str!("text")
					} else {
						jni_str!("error")
					};
					let value = self
						.env
						.call_method(&self.object, method, jni_sig!("()Ljava/lang/String;"), &[])?
						.l()?;
					if value.is_null() {
						return Ok(if state == 1 {
							Ok(None)
						} else {
							Err("Device speech recognition failed; check Android speech settings".into())
						});
					}
					let value = self
						.env
						.cast_local::<JString>(value)?
						.try_to_string(self.env)?;
					return Ok(if state == 1 {
						Ok(Some(value))
					} else {
						Err(value)
					});
				},
			}
		}
	}

	fn close(&mut self) -> Result<(), String> {
		self.env.exception_clear();
		self.closed = true;
		let result = self
			.env
			.call_method(&self.object, jni_str!("close"), jni_sig!("()V"), &[])
			.map(|_| ())
			.map_err(|error| format!("Cannot stop Android speech recognition: {error}"));
		if result.is_err() {
			self.env.exception_clear();
		}
		result
	}
}

impl Drop for Recognition<'_, '_> {
	fn drop(&mut self) {
		if !self.closed
			&& let Err(error) = self.close()
		{
			tracing::warn!(%error, "cannot release Android speech recognition");
		}
	}
}
