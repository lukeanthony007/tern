package so.stencil.platform;

import android.content.Intent;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.speech.RecognitionListener;
import android.speech.RecognizerIntent;
import android.speech.SpeechRecognizer;
import android.util.Log;
import java.util.ArrayList;

/** One utterance. Every recognizer operation and lifecycle transition uses the main looper. */
public final class SpeechRecognition implements RecognitionListener {
    private final StencilActivity activity;
    private final Handler ui = new Handler(Looper.getMainLooper());
    private final SpeechRecognitionState state = new SpeechRecognitionState();
    // UI thread only. Each request has a new listener, so old engine callbacks
    // can never reach a later utterance, including after cancellation/retry.
    private SpeechRecognizer recognizer;
    private Runnable deadline;
    private boolean speaking;
    private boolean processing;
    private boolean listening;
    private boolean ready;

    SpeechRecognition(StencilActivity activity) {
        this.activity = activity;
    }

    void start() {
        ui.post(() -> {
            if (state.active()) activity.startSpeechRecognition(this);
        });
    }

    boolean active() { return state.active(); }

    void awaitingPermission() {
        arm(120000, () -> fail("Microphone permission was not answered; allow it and tap Call again"));
    }

    /** Called by the activity only after RECORD_AUDIO was granted. */
    void listen() {
        if (!state.active() || listening) return;
        listening = true;
        disarm();
        try {
            if (Build.VERSION.SDK_INT >= 31
                    && SpeechRecognizer.isOnDeviceRecognitionAvailable(activity)) {
                recognizer = SpeechRecognizer.createOnDeviceSpeechRecognizer(activity);
            } else if (SpeechRecognizer.isRecognitionAvailable(activity)) {
                recognizer = SpeechRecognizer.createSpeechRecognizer(activity);
            } else {
                fail("No Android speech service is available; enable Google or Samsung speech recognition in Settings");
                return;
            }
            recognizer.setRecognitionListener(this);
            Intent intent = new Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH);
            intent.putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL,
                    RecognizerIntent.LANGUAGE_MODEL_FREE_FORM);
            intent.putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, false);
            intent.putExtra(RecognizerIntent.EXTRA_MAX_RESULTS, 1);
            intent.putExtra(RecognizerIntent.EXTRA_PREFER_OFFLINE, true);
            intent.putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_COMPLETE_SILENCE_LENGTH_MILLIS, 1200L);
            intent.putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_POSSIBLY_COMPLETE_SILENCE_LENGTH_MILLIS, 800L);
            arm(12000, () -> fail("Android speech recognition did not become ready; check the speech service and try again"));
            recognizer.startListening(intent);
        } catch (SecurityException denied) {
            fail("Microphone access is blocked; allow Microphone in the app's Android permissions");
        } catch (RuntimeException error) {
            fail("Cannot start Android speech recognition; check the device's speech service: "
                    + error.getMessage());
        }
    }

    public int awaitStep() throws InterruptedException { return state.awaitStep(); }
    public float level() { return state.level(); }
    public String text() { return state.text(); }
    public String error() { return state.error(); }

    /** Immediately closes the mailbox; native cancellation never waits for the UI thread. */
    public void close() {
        state.close();
        ui.post(this::release);
    }

    void interrupted() {
        fail("Speech recognition was cancelled because the app left the foreground; return and tap Call again");
    }

    void fail(String error) {
        finish(null, error);
    }

    private void finish(String text, String error) {
        state.finish(text, error);
        release();
    }

    private void disarm() {
        if (deadline != null) ui.removeCallbacks(deadline);
        deadline = null;
    }

    private void arm(long millis, Runnable action) {
        disarm();
        deadline = () -> {
            deadline = null;
            if (state.active()) action.run();
        };
        ui.postDelayed(deadline, millis);
    }

    private void release() {
        disarm();
        SpeechRecognizer engine = recognizer;
        recognizer = null;
        activity.releaseSpeechRecognition(this);
        if (engine != null) {
            try {
                engine.cancel();
            } catch (RuntimeException error) {
                Log.w("stencil", "cannot cancel Android speech recognition", error);
            } finally {
                try {
                    engine.destroy();
                } catch (RuntimeException error) {
                    Log.w("stencil", "cannot destroy Android speech recognition", error);
                }
            }
        }
    }

    @Override public void onReadyForSpeech(Bundle params) {
        if (!state.active() || processing || speaking || ready) return;
        ready = true;
        state.ready();
        arm(8000, () -> finish(null, null));
    }

    @Override public void onBeginningOfSpeech() {
        if (!state.active() || processing || speaking) return;
        speaking = true;
        // Some Android providers omit onRmsChanged entirely.
        state.hearing(2f);
        arm(45000, () -> {
            beginProcessing();
            try {
                recognizer.stopListening();
            } catch (SecurityException denied) {
                fail("Microphone access was revoked; allow Microphone in the app's Android permissions");
            } catch (RuntimeException error) {
                fail("Android could not finish the utterance; try calling again");
            }
        });
    }

    @Override public void onRmsChanged(float rmsdB) {
        if (speaking && !processing) state.hearing(rmsdB);
    }

    private void beginProcessing() {
        if (!state.active() || processing) return;
        processing = true;
        state.processing();
        arm(12000, () -> fail("Android speech recognition timed out while processing; check the speech service or network"));
    }

    @Override public void onEndOfSpeech() { beginProcessing(); }

    @Override public void onResults(Bundle results) {
        if (!state.active()) return;
        beginProcessing();
        ArrayList<String> matches = results == null ? null
                : results.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION);
        finish(matches == null || matches.isEmpty() ? null : matches.get(0), null);
    }

    @Override public void onError(int error) {
        if (!state.active()) return;
        switch (error) {
            case SpeechRecognizer.ERROR_NO_MATCH:
            case SpeechRecognizer.ERROR_SPEECH_TIMEOUT:
                finish(null, null);
                return;
            case SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS:
                fail("Microphone access is blocked; allow Microphone in the app's Android permissions and check Android's microphone privacy switch");
                return;
            case SpeechRecognizer.ERROR_NETWORK:
            case SpeechRecognizer.ERROR_NETWORK_TIMEOUT:
            case SpeechRecognizer.ERROR_SERVER:
            case SpeechRecognizer.ERROR_SERVER_DISCONNECTED:
                fail("Android's speech service could not connect; check the network or install an offline speech language in Settings");
                return;
            case SpeechRecognizer.ERROR_AUDIO:
                fail("Android cannot access the microphone; check the microphone privacy switch and close other recording apps");
                return;
            case SpeechRecognizer.ERROR_RECOGNIZER_BUSY:
                fail("Android speech recognition is busy; close other microphone apps and tap Call again");
                return;
            case SpeechRecognizer.ERROR_TOO_MANY_REQUESTS:
                fail("Android's speech service is rate limiting requests; wait before calling again");
                return;
            case SpeechRecognizer.ERROR_LANGUAGE_NOT_SUPPORTED:
            case SpeechRecognizer.ERROR_LANGUAGE_UNAVAILABLE:
                fail("The speech language is unavailable; install or enable the device's offline speech language in Settings");
                return;
            default:
                fail("Android speech recognition stopped (error " + error
                        + "); check the speech service and tap Call again");
        }
    }

    // Never request, retain or forward raw audio or partial words.
    @Override public void onBufferReceived(byte[] buffer) {}
    @Override public void onPartialResults(Bundle results) {}
    @Override public void onEvent(int eventType, Bundle params) {}
}
