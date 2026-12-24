//! Local Android speech synthesis into a private, short-lived WAV file.

use std::{
	fs::File,
	io::Read,
	time::{Duration, Instant},
};

use jni::{
	Env, jni_sig, jni_str,
	objects::{JObject, JString, JValue},
};

const MAX_BYTES: usize = 256 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(90);

/// Synthesizes one plain-text passage with an installed offline device voice.
///
/// Call from a worker, never the UI thread. Android serializes synthesis on a
/// background queue. Cancellation is checked between waits of at most 50 ms and
/// while reading the result; queueing, initialization and synthesis have a
/// combined 90-second deadline. The engine also has 15-second initialization
/// and 60-second synthesis waits. Android service calls themselves cannot be
/// timed out by JNI, so a stalled engine may finish its cleanup later.
///
/// The returned WAV is at most 256 MiB. The private cache file is unlinked on
/// success, cancellation and failure. A missing engine, missing offline voice,
/// full queue, or passage exceeding Android's speech input limit returns an
/// error; this never requests a voice download or falls back to a network
/// voice.
pub fn speech_wav(text: &str, cancelled: impl Fn() -> bool) -> Result<Vec<u8>, String> {
	let started = Instant::now();
	check_wait(&cancelled, started)?;
	super::storage::with_activity(|env, activity| {
		let text = env.new_string(text)?;
		let object = env
			.call_method(
				activity,
				jni_str!("synthesizeSpeech"),
				jni_sig!("(Ljava/lang/String;)Lso/stencil/platform/SpeechSynthesis;"),
				&[JValue::Object(&text)],
			)?
			.l()?;
		let mut job = Job { env, object, closed: false };
		let result = job
			.wait(&cancelled, started)
			.map_err(|error| format!("Android speech bridge: {error}"))
			.and_then(|path| path)
			.and_then(|path| read_wav(&path, &cancelled, started));
		let cleanup = job.close();
		Ok(match (result, cleanup) {
			(Ok(bytes), Ok(())) => Ok(bytes),
			(Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
			(Err(error), Err(cleanup)) => Err(format!("{error}; {cleanup}")),
		})
	})?
}

struct Job<'env, 'local> {
	env:    &'env mut Env<'local>,
	object: JObject<'local>,
	closed: bool,
}

impl Job<'_, '_> {
	fn wait(
		&mut self,
		cancelled: &impl Fn() -> bool,
		started: Instant,
	) -> jni::errors::Result<Result<String, String>> {
		loop {
			if let Err(error) = check_wait(cancelled, started) {
				return Ok(Err(error));
			}
			let state = self
				.env
				.call_method(&self.object, jni_str!("awaitStep"), jni_sig!("()I"), &[])?
				.i()?;
			if state == 0 {
				continue;
			}
			let value = if state == 1 {
				self.env.call_method(
					&self.object,
					jni_str!("path"),
					jni_sig!("()Ljava/lang/String;"),
					&[],
				)?
			} else {
				self.env.call_method(
					&self.object,
					jni_str!("error"),
					jni_sig!("()Ljava/lang/String;"),
					&[],
				)?
			}
			.l()?;
			if value.is_null() {
				return Ok(Err("Device speech synthesis returned no result".into()));
			}
			let value = self
				.env
				.cast_local::<JString>(value)?
				.try_to_string(self.env)?;
			return Ok(if state == 1 { Ok(value) } else { Err(value) });
		}
	}

	fn close(&mut self) -> Result<(), String> {
		// A failed JNI call may leave an exception pending. Clear it before
		// calling Java's cleanup, including when unwinding through Drop.
		self.env.exception_clear();
		self.closed = true;
		let result = self
			.env
			.call_method(&self.object, jni_str!("close"), jni_sig!("()V"), &[])
			.map(|_| ())
			.map_err(|error| format!("Cannot remove the private speech file: {error}"));
		if result.is_err() {
			self.env.exception_clear();
		}
		result
	}
}

impl Drop for Job<'_, '_> {
	fn drop(&mut self) {
		if !self.closed
			&& let Err(error) = self.close()
		{
			tracing::warn!(%error, "cannot release Android speech synthesis");
		}
	}
}

fn check_wait(cancelled: &impl Fn() -> bool, started: Instant) -> Result<(), String> {
	if cancelled() {
		Err("Device speech synthesis was cancelled".into())
	} else if started.elapsed() >= TIMEOUT {
		Err("Device speech synthesis timed out".into())
	} else {
		Ok(())
	}
}

fn read_wav(
	path: &str,
	cancelled: &impl Fn() -> bool,
	started: Instant,
) -> Result<Vec<u8>, String> {
	check_wait(cancelled, started)?;
	let mut file =
		File::open(path).map_err(|error| format!("Cannot read device speech: {error}"))?;
	let size = file
		.metadata()
		.map_err(|error| format!("Cannot measure device speech: {error}"))?
		.len();
	if size == 0 || size > MAX_BYTES as u64 {
		return Err("Device speech output is empty or exceeds 256 MiB".into());
	}
	let size = size as usize;
	let mut bytes = Vec::new();
	bytes
		.try_reserve_exact(size)
		.map_err(|error| format!("Cannot hold device speech: {error}"))?;
	bytes.resize(size, 0);
	for chunk in bytes.chunks_mut(64 * 1024) {
		check_wait(cancelled, started)?;
		file
			.read_exact(chunk)
			.map_err(|error| format!("Cannot read device speech: {error}"))?;
	}
	Ok(bytes)
}
