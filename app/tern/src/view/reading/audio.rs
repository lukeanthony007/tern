//! Local speech synthesis on a worker, with native, seekable PCM playback.

#[cfg(desktop)]
use std::{
	fs::{self, File},
	io::{Read, Write},
	process::{Child, Stdio},
	time::Instant,
};
use std::{ops::Range, sync::Arc, time::Duration};

use parking_lot::Mutex;
use stencil_platform::audio::LiveOutput;

use super::Phase;

// Start speaking before a long reply finishes rendering. Subsequent
// passages can render ahead while the first one plays.
const FIRST_CHARS: usize = 450;
const CHUNK_CHARS: usize = 1_500;
const MAX_BYTES: u64 = 256 * 1024 * 1024;
#[cfg(desktop)]
const SYNTHESIS_TIMEOUT: Duration = Duration::from_secs(120);

pub(in crate::view) struct Audio {
	state:  Arc<Mutex<Playback>>,
	events: flume::Receiver<Result<(), String>>,
	cancel: Option<flume::Sender<()>>,
	wake:   flume::Sender<()>,
	error:  Option<String>,
}

impl Audio {
	pub(in crate::view) fn start(text: Arc<str>, silent: bool) -> Self {
		let (send, events) = flume::unbounded();
		let (cancel, cancelled) = flume::bounded(1);
		let (wake, changes) = flume::bounded(1);
		let mut audio = Self {
			state: Arc::new(Mutex::new(Playback::default())),
			events,
			cancel: Some(cancel),
			wake: wake.clone(),
			error: None,
		};
		let playback = Arc::clone(&audio.state);
		let output_cancel = cancelled.clone();
		let output_events = send.clone();
		let output_state = Arc::clone(&playback);
		if let Err(error) =
			stencil_thread::Builder::new("tern-reading-output", stencil_thread::Qos::User).spawn(
				move || {
					if let Err(error) = play(&output_state, &output_cancel, &changes, silent) {
						let _ = output_events.send(Err(error));
					}
				},
			) {
			audio.error = Some(format!("Could not start speech playback: {error}"));
		}
		if let Err(error) = stencil_thread::Builder::new("tern-reading", stencil_thread::Qos::Utility)
			.spawn(move || {
				if let Err(error) = synthesize(&text, &cancelled, &send, &playback, &wake) {
					let _ = send.send(Err(error));
				}
			}) {
			audio.error = Some(format!("Could not start speech generation: {error}"));
		}
		if audio.error.is_some() {
			audio.cancel.take();
		}
		audio
	}

	/// Receives completed chunks without waiting for synthesis or playback.
	pub(in crate::view) fn poll(&mut self) -> Result<Phase, String> {
		if let Some(error) = &self.error {
			return Err(error.clone());
		}
		while let Ok(event) = self.events.try_recv() {
			match event {
				Ok(()) => self.state.lock().complete = true,
				Err(error) => return self.fail(error),
			}
		}
		if self.events.is_disconnected() && self.events.is_empty() && !self.state.lock().complete {
			return self.fail("Speech generation stopped before finishing the reply.".into());
		}
		Ok(self.state.lock().phase())
	}

	/// Meter the last few milliseconds actually played, not synthesized ahead.
	#[cfg(target_os = "android")]
	pub(in crate::view) fn level(&self) -> f32 {
		let audio = self.state.lock();
		let end = audio.cursor as usize;
		let peak = (end.saturating_sub(256)..end)
			.step_by(4)
			.map(|frame| audio.sample(frame, 0).abs())
			.fold(0.0f32, f32::max);
		(peak * 2.).min(1.)
	}

	fn fail(&mut self, error: String) -> Result<Phase, String> {
		self.cancel.take();
		self.error = Some(error.clone());
		Err(error)
	}

	pub(super) fn position(&self) -> f64 {
		let state = self.state.lock();
		if state.rate == 0 {
			0.0
		} else {
			state.cursor / f64::from(state.rate)
		}
	}

	/// Duration of the passages generated so far; grows for long replies.
	pub(super) fn duration(&self) -> f64 {
		let state = self.state.lock();
		if state.rate == 0 {
			0.0
		} else {
			state.frames as f64 / f64::from(state.rate)
		}
	}

	pub(super) fn pause(&mut self) {
		self.state.lock().paused = true;
		let _ = self.wake.try_send(());
	}

	pub(super) fn toggle(&mut self) {
		let mut state = self.state.lock();
		if state.complete && state.cursor >= state.frames as f64 && state.frames != 0 {
			state.cursor = 0.0;
			state.paused = false;
		} else {
			state.paused = !state.paused;
		}
		let _ = self.wake.try_send(());
	}

	pub(super) fn seek(&mut self, seconds: f64) {
		self.state.lock().seek(seconds);
		let _ = self.wake.try_send(());
	}

	pub(super) fn set_speed(&mut self, rate: f64) {
		if rate.is_finite() && rate > 0.0 {
			self.state.lock().speed = rate.clamp(0.25, 4.0);
		}
	}
}

impl Drop for Audio {
	fn drop(&mut self) {
		// Workers own native output and child cleanup; disconnect never joins the
		// UI.
		self.cancel.take();
	}
}

struct Playback {
	clips:    Vec<(usize, Clip)>,
	frames:   usize,
	rate:     u32,
	channels: u16,
	cursor:   f64,
	speed:    f64,
	paused:   bool,
	complete: bool,
	active:   bool,
}

impl Default for Playback {
	fn default() -> Self {
		Self {
			clips:    Vec::new(),
			frames:   0,
			rate:     0,
			channels: 0,
			cursor:   0.0,
			speed:    1.0,
			paused:   false,
			complete: false,
			active:   false,
		}
	}
}

impl Playback {
	fn phase(&self) -> Phase {
		if self.complete && self.cursor >= self.frames as f64 && !self.active {
			Phase::Finished
		} else if self.paused {
			Phase::Paused
		} else if self.cursor >= self.frames as f64 && !self.active {
			Phase::Loading
		} else {
			Phase::Playing
		}
	}

	fn wants_output(&self) -> bool {
		!self.paused && self.cursor < self.frames as f64
	}

	fn seek(&mut self, seconds: f64) {
		if seconds.is_finite() {
			self.cursor = (seconds * f64::from(self.rate)).clamp(0.0, self.frames as f64);
		}
	}

	fn sample(&self, frame: usize, channel: usize) -> f32 {
		let index = self.clips.partition_point(|(start, _)| *start <= frame) - 1;
		let (start, clip) = &self.clips[index];
		let offset = clip.data.start + ((frame - start) * usize::from(self.channels) + channel) * 2;
		f32::from(i16::from_le_bytes([clip.bytes[offset], clip.bytes[offset + 1]])) / 32768.0
	}

	/// Linear interpolation keeps fractional playback rates continuous across
	/// chunks.
	fn fill(&mut self, out: &mut [f32]) {
		out.fill(0.0);
		if self.paused || self.channels == 0 {
			return;
		}
		for frame in out.chunks_exact_mut(usize::from(self.channels)) {
			if self.cursor >= self.frames as f64 {
				break;
			}
			let at = self.cursor as usize;
			let next = (at + 1).min(self.frames - 1);
			let fraction = (self.cursor - at as f64) as f32;
			for (channel, sample) in frame.iter_mut().enumerate() {
				let a = self.sample(at, channel);
				*sample = if fraction == 0. {
					a
				} else {
					a + (self.sample(next, channel) - a) * fraction
				};
			}
			self.cursor = (self.cursor + self.speed).min(self.frames as f64);
		}
	}
}

/// Native output is created, drained and dropped here, never on the UI thread.
fn play(
	playback: &Arc<Mutex<Playback>>,
	cancel: &flume::Receiver<()>,
	changes: &flume::Receiver<()>,
	silent: bool,
) -> Result<(), String> {
	let mut output: Option<LiveOutput> = None;
	loop {
		if cancel.is_disconnected() {
			return Ok(());
		}
		let paused = playback.lock().paused;
		if output
			.as_ref()
			.is_some_and(|output| paused || output.finished())
		{
			// finished() includes the final period draining from the native sink.
			drop(output.take());
			playback.lock().active = false;
		}
		let mut state = playback.lock();
		if output.is_none() && state.wants_output() {
			let (rate, channels) = (state.rate, state.channels);
			state.active = true;
			drop(state);
			let callback_state = Arc::clone(playback);
			output = Some(
				LiveOutput::start(
					rate,
					channels,
					silent,
					Box::new(move |out| {
						let mut state = callback_state.lock();
						state.fill(out);
						state.wants_output()
					}),
				)
				.map_err(|error| format!("Could not play the reply: {error}"))?,
			);
		} else {
			drop(state);
		}
		if output.is_none() {
			// No device or periodic wakeups while paused or finished.
			if changes.recv().is_err() {
				return Ok(());
			}
		} else if let Err(flume::RecvTimeoutError::Disconnected) =
			changes.recv_timeout(Duration::from_millis(10))
		{
			return Ok(());
		}
	}
}

struct Clip {
	bytes:    Vec<u8>,
	data:     Range<usize>,
	rate:     u32,
	channels: u16,
}

impl Clip {
	fn frames(&self) -> usize {
		self.data.len() / (usize::from(self.channels) * 2)
	}

	// The platform's sound WAV reader is private. Keep the voice's PCM16 in its
	// original allocation rather than expanding a long reply to float samples.
	fn parse(bytes: Vec<u8>) -> Result<Self, String> {
		let invalid = || {
			"Speech generated an invalid or unsupported WAV (expected 16-bit mono/stereo PCM)."
				.to_owned()
		};
		if bytes.get(..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
			return Err(invalid());
		}
		let length = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
		let end = length
			.checked_add(8)
			.filter(|end| *end <= bytes.len())
			.ok_or_else(invalid)?;
		let mut offset = 12;
		let mut format = None;
		let mut data = None;
		while offset + 8 <= end {
			let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
			let start = offset + 8;
			let stop = start
				.checked_add(size)
				.filter(|stop| *stop <= end)
				.ok_or_else(invalid)?;
			match &bytes[offset..offset + 4] {
				b"fmt " if size >= 16 => {
					let tag = u16::from_le_bytes(bytes[start..start + 2].try_into().unwrap());
					let channels = u16::from_le_bytes(bytes[start + 2..start + 4].try_into().unwrap());
					let rate = u32::from_le_bytes(bytes[start + 4..start + 8].try_into().unwrap());
					let align = u16::from_le_bytes(bytes[start + 12..start + 14].try_into().unwrap());
					let bits = u16::from_le_bytes(bytes[start + 14..start + 16].try_into().unwrap());
					if tag != 1
						|| !(1..=2).contains(&channels)
						|| bits != 16
						|| align != channels * 2
						|| !(8_000..=192_000).contains(&rate)
					{
						return Err(invalid());
					}
					format = Some((rate, channels));
				},
				b"data" => data = Some(start..stop),
				_ => {},
			}
			offset = stop.checked_add(size & 1).ok_or_else(invalid)?;
		}
		let (rate, channels) = format.ok_or_else(invalid)?;
		let data = data.ok_or_else(invalid)?;
		if data.is_empty() || data.len() % (usize::from(channels) * 2) != 0 {
			return Err(invalid());
		}
		Ok(Self { bytes, data, rate, channels })
	}
}

/// Prefer paragraph/sentence boundaries, without dropping any of a long reply.
fn passage(text: &str, chars: usize) -> (&str, &str) {
	let Some((limit, _)) = text.char_indices().nth(chars) else {
		return (text, "");
	};
	let prefix = &text[..limit];
	let split = prefix
		.char_indices()
		.rev()
		.find(|(at, ch)| *at >= limit / 2 && matches!(*ch, '\n' | '.' | '!' | '?' | ' '))
		.map_or(limit, |(at, ch)| at + ch.len_utf8());
	text.split_at(split)
}

/// Owns the child until reaped, even when a file operation or cancellation
/// fails.
#[cfg(desktop)]
struct Synthesis {
	child:  Child,
	reaped: bool,
}

#[cfg(desktop)]
impl Drop for Synthesis {
	fn drop(&mut self) {
		if self.reaped {
			return;
		}
		#[cfg(unix)]
		{
			// SAFETY: this child was spawned in its own process group. Its PID is
			// still reserved until wait(), so this cannot target an unrelated
			// group.
			unsafe {
				libc::kill(-(self.child.id() as i32), libc::SIGKILL);
			}
		}
		let _ = self.child.kill();
		let _ = self.child.wait();
	}
}

#[cfg(desktop)]
fn private_file(path: &std::path::Path) -> Result<File, String> {
	let mut options = fs::OpenOptions::new();
	options.write(true).create(true).truncate(true);
	#[cfg(unix)]
	{
		use std::os::unix::fs::OpenOptionsExt;
		options.mode(0o600);
	}
	options
		.open(path)
		.map_err(|error| format!("Could not create a private speech file: {error}"))
}

fn synthesize(
	text: &str,
	cancel: &flume::Receiver<()>,
	send: &flume::Sender<Result<(), String>>,
	playback: &Arc<Mutex<Playback>>,
	wake: &flume::Sender<()>,
) -> Result<(), String> {
	#[cfg(desktop)]
	let dir = tempfile::Builder::new()
		.prefix("tern-reading-")
		.tempdir()
		.map_err(|error| format!("Could not create a private speech directory: {error}"))?;
	#[cfg(desktop)]
	let [input, output, errors] =
		["text.txt", "speech.wav", "stderr.txt"].map(|name| dir.path().join(name));
	let mut remaining = text;
	let mut total = 0;
	while !remaining.is_empty() {
		if cancel.is_disconnected() {
			return Ok(());
		}
		let (part, rest) = passage(remaining, if total == 0 { FIRST_CHARS } else { CHUNK_CHARS });
		remaining = rest;
		if part.trim().is_empty() {
			continue;
		}
		#[cfg(target_os = "android")]
		let bytes = stencil_platform::android::speech_wav(part, || cancel.is_disconnected())?;
		#[cfg(desktop)]
		let bytes = {
			private_file(&input)?
				.write_all(part.as_bytes())
				.map_err(|error| format!("Could not write the reply for speech: {error}"))?;
			// Never mistake a preceding passage's WAV for this one's output.
			if output.exists() {
				fs::remove_file(&output)
					.map_err(|error| format!("Could not replace speech audio: {error}"))?;
			}
			let mut command = crate::omp::carly_command().map_err(|_| {
				"Read aloud needs an installed omp with local speech support.".to_owned()
			})?;
			command
				.args(["say", "--file"])
				.arg(&input)
				.arg("--out")
				.arg(&output)
				.stdin(Stdio::null())
				.stdout(Stdio::null())
				.stderr(private_file(&errors)?);
			#[cfg(unix)]
			{
				use std::os::unix::process::CommandExt;
				command.process_group(0);
			}
			let mut child = Synthesis {
				child:  command
					.spawn()
					.map_err(|error| format!("Could not start omp say: {error}"))?,
				reaped: false,
			};
			let started = Instant::now();
			let status = loop {
				if let Some(status) = child
					.child
					.try_wait()
					.map_err(|error| format!("Could not check speech generation: {error}"))?
				{
					child.reaped = true;
					break status;
				}
				if fs::metadata(&output).is_ok_and(|file| file.len() > MAX_BYTES - total)
					|| fs::metadata(&errors).is_ok_and(|file| file.len() > 1024 * 1024)
				{
					return Err("The speech generator exceeded the reading file size limit.".into());
				}
				if started.elapsed() >= SYNTHESIS_TIMEOUT {
					return Err(
						"Generating speech for one passage took longer than two minutes. Try reading \
						 the reply again."
							.into(),
					);
				}
				match cancel.recv_timeout(Duration::from_millis(25)) {
					Err(flume::RecvTimeoutError::Timeout) => {},
					_ => return Ok(()),
				}
			};
			drop(child);
			let mut detail = String::new();
			File::open(&errors)
				.and_then(|file| file.take(4096).read_to_string(&mut detail))
				.map_err(|error| format!("Could not read the speech generator's result: {error}"))?;
			if !status.success() {
				return Err(format!(
					"The local speech generator failed ({status}). Check that omp speech is available \
					 and try again."
				));
			}
			if detail.contains("nothing speakable") {
				continue;
			}
			let size = fs::metadata(&output)
				.map_err(|error| format!("omp say produced no readable speech audio: {error}"))?
				.len();
			if size > MAX_BYTES - total {
				return Err("Speech audio exceeded the 256 MiB reading limit.".into());
			}
			fs::read(&output).map_err(|error| format!("Could not read speech audio: {error}"))?
		};
		total += bytes.len() as u64;
		if bytes.is_empty() || total > MAX_BYTES {
			return Err("Speech audio was empty or exceeded the 256 MiB reading limit.".into());
		}
		if cancel.is_disconnected() {
			return Ok(());
		}
		let clip = Clip::parse(bytes)?;
		let mut state = playback.lock();
		let first = state.rate == 0;
		if !first && (state.rate != clip.rate || state.channels != clip.channels) {
			return Err("The speech voice changed audio format between passages.".into());
		}
		state.rate = clip.rate;
		state.channels = clip.channels;
		let start = state.frames;
		state.frames += clip.frames();
		state.clips.push((start, clip));
		drop(state);
		let _ = wake.try_send(());
	}
	if playback.lock().frames == 0 {
		return Err("This reply contains no speakable text.".into());
	}
	let _ = send.send(Ok(()));
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn wav(samples: &[i16], channels: u16) -> Vec<u8> {
		let mut bytes = b"RIFF".to_vec();
		bytes.extend_from_slice(&(36 + samples.len() as u32 * 2).to_le_bytes());
		bytes.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0");
		bytes.extend_from_slice(&channels.to_le_bytes());
		bytes.extend_from_slice(&8_000u32.to_le_bytes());
		bytes.extend_from_slice(&(8_000u32 * u32::from(channels) * 2).to_le_bytes());
		bytes.extend_from_slice(&(channels * 2).to_le_bytes());
		bytes.extend_from_slice(&16u16.to_le_bytes());
		bytes.extend_from_slice(b"data");
		bytes.extend_from_slice(&(samples.len() as u32 * 2).to_le_bytes());
		for sample in samples {
			bytes.extend_from_slice(&sample.to_le_bytes());
		}
		bytes
	}

	fn playback(samples: &[i16], channels: u16) -> Playback {
		let clip = Clip::parse(wav(samples, channels)).unwrap();
		Playback {
			frames: clip.frames(),
			clips: vec![(0, clip)],
			rate: 8_000,
			channels,
			complete: true,
			..Playback::default()
		}
	}

	#[test]
	fn finished_waits_for_the_native_tail_to_drain() {
		let mut state = playback(&[8_192], 1);
		state.active = true;
		state.fill(&mut [0.0]);
		assert!(!state.wants_output());
		assert_eq!(state.phase(), Phase::Playing);
		state.active = false;
		assert_eq!(state.phase(), Phase::Finished);
		state.seek(0.0);
		assert!(state.wants_output());
		state.paused = true;
		assert!(!state.wants_output());
		assert_eq!(state.phase(), Phase::Paused);
	}

	#[test]
	fn empty_reply_has_a_clear_error_instead_of_zero_duration_success() {
		let (_cancel, cancelled) = flume::bounded(1);
		let (send, events) = flume::unbounded();
		let state = Arc::new(Mutex::new(Playback::default()));
		let (wake, _changes) = flume::bounded(1);
		let error = synthesize(" \n\t", &cancelled, &send, &state, &wake).unwrap_err();
		assert_eq!(error, "This reply contains no speakable text.");
		assert!(events.is_empty());
	}

	#[test]
	fn callback_pauses_seeks_and_finishes_with_silence() {
		let mut state = playback(&[0, 8_192, 16_384, 24_576], 1);
		let mut out = [1.0; 2];
		state.fill(&mut out);
		assert_eq!(out, [0.0, 0.25]);
		state.paused = true;
		state.fill(&mut out);
		assert_eq!(out, [0.0; 2]);
		assert_eq!(state.cursor, 2.0);
		state.seek(1.0 / 8_000.0);
		state.paused = false;
		state.fill(&mut out);
		assert_eq!(out, [0.25, 0.5]);
		state.fill(&mut out);
		assert_eq!(out, [0.75, 0.0]);
		assert_eq!(state.phase(), Phase::Finished);
		state.seek(-1.0);
		assert_eq!(state.cursor, 0.0);
		state.seek(f64::NAN);
		assert_eq!(state.cursor, 0.0);
	}

	#[test]
	fn faster_playback_skips_frames_without_seeking_past_the_end() {
		let mut state = playback(&[0, 8_192, 16_384, 24_576], 1);
		state.speed = 2.0;
		let mut out = [1.0; 3];
		state.fill(&mut out);
		assert_eq!(out, [0.0, 0.5, 0.0]);
		assert_eq!(state.phase(), Phase::Finished);
		state.seek(100.0);
		assert_eq!(state.cursor, 4.0);
	}

	#[test]
	fn fractional_speed_interpolates_across_passages_and_channels() {
		let mut state = playback(&[0, 8_192, 16_384, 24_576], 2);
		let second = Clip::parse(wav(&[-16_384, -8_192], 2)).unwrap();
		state.clips.push((2, second));
		state.frames = 3;
		state.speed = 0.5;
		state.cursor = 1.0;
		let mut out = [0.0; 6];
		state.fill(&mut out);
		assert_eq!(out, [0.5, 0.75, 0.0, 0.25, -0.5, -0.25]);
	}

	#[test]
	fn waits_for_next_passage_without_advancing_or_finishing() {
		let mut state = playback(&[8_192], 1);
		state.complete = false;
		let mut out = [1.0; 3];
		state.fill(&mut out);
		assert_eq!(out, [0.25, 0.0, 0.0]);
		assert_eq!(state.cursor, 1.0);
		assert_eq!(state.phase(), Phase::Loading);
		state
			.clips
			.push((1, Clip::parse(wav(&[16_384], 1)).unwrap()));
		state.frames += 1;
		state.complete = true;
		state.fill(&mut out);
		assert_eq!(out, [0.5, 0.0, 0.0]);
		assert_eq!(state.phase(), Phase::Finished);
	}

	#[test]
	fn rejects_truncated_or_misaligned_wav() {
		let valid = wav(&[123, 456], 2);
		for end in 0..valid.len() {
			assert!(Clip::parse(valid[..end].to_vec()).is_err());
		}
		assert!(Clip::parse(wav(&[123], 2)).is_err());
		assert!(Clip::parse(wav(&[], 1)).is_err());
	}

	#[test]
	fn long_unicode_replies_split_without_loss() {
		let text = "A sentence with words. 🦜\n".repeat(600);
		let mut remaining = text.as_str();
		let mut joined = String::new();
		while !remaining.is_empty() {
			let (part, rest) = passage(remaining, CHUNK_CHARS);
			assert!(part.chars().count() <= CHUNK_CHARS);
			assert!(!part.is_empty());
			joined.push_str(part);
			remaining = rest;
		}
		assert_eq!(joined, text);
	}

	#[cfg(desktop)]
	/// Opt-in: real local omp synthesis, native silent output, no speakers.
	#[test]
	#[ignore = "requires installed omp speech setup; synthesizes locally, never uses speakers"]
	fn actual_omp_wav_plays_silently() {
		let mut audio = Audio::start(Arc::from("This is a short reading check."), true);
		let deadline = Instant::now() + Duration::from_secs(125);
		loop {
			let phase = audio
				.poll()
				.expect("omp should generate a playable PCM WAV");
			if audio.duration() > 0.0 {
				break;
			}
			assert_ne!(phase, Phase::Finished, "the spoken sentence should produce audio");
			assert!(Instant::now() < deadline, "speech synthesis should finish within its deadline");
			std::thread::sleep(Duration::from_millis(20));
		}
		audio.toggle();
		audio.seek(audio.duration() / 2.0);
		let middle = audio.position();
		assert!((middle - audio.duration() / 2.0).abs() < 0.001);
		audio.set_speed(2.0);
		audio.toggle();
		while audio.poll().unwrap() != Phase::Finished {
			assert!(Instant::now() < deadline, "silent native playback should finish");
			std::thread::sleep(Duration::from_millis(20));
		}
		assert!(audio.position() > middle);
		assert!((audio.position() - audio.duration()).abs() < 0.001);
		assert!(!audio.state.lock().active, "finished output should have drained and closed");

		audio.toggle();
		while audio.position() == 0.0 {
			audio.poll().unwrap();
			assert!(Instant::now() < deadline, "replay should open a fresh silent output");
			std::thread::sleep(Duration::from_millis(20));
		}
		audio.toggle();
		while audio.state.lock().active {
			audio.poll().unwrap();
			assert!(Instant::now() < deadline, "paused output should close off the UI thread");
			std::thread::sleep(Duration::from_millis(20));
		}
		assert_eq!(audio.poll().unwrap(), Phase::Paused);
	}
}
