package so.stencil.platform;

import android.content.Context;
import android.os.Bundle;
import android.os.Process;
import android.speech.tts.TextToSpeech;
import android.speech.tts.UtteranceProgressListener;
import android.speech.tts.Voice;
import java.io.File;
import java.io.IOException;
import java.util.Locale;
import java.util.Set;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.FutureTask;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;

/** One local, file-only synthesis, polled and released by a native worker. */
public final class SpeechSynthesis {
    private static final long MAX_BYTES = 256L * 1024 * 1024;
    private static final ThreadPoolExecutor QUEUE = new ThreadPoolExecutor(
            1, 1, 30, TimeUnit.SECONDS, new ArrayBlockingQueue<>(1), work -> {
                Thread thread = new Thread(() -> {
                    Process.setThreadPriority(Process.THREAD_PRIORITY_BACKGROUND);
                    work.run();
                }, "stencil-speech");
                thread.setDaemon(true);
                return thread;
            });

    static {
        QUEUE.allowCoreThreadTimeOut(true);
    }

    private final FutureTask<Void> task;
    private volatile File file;
    private boolean closed;
    // 0: queued or working, 1: ready to read, -1: failed.
    private int state;
    private String error;

    public SpeechSynthesis(Context context, String text) {
        task = new FutureTask<>(() -> {
            synthesize(context, text);
            return null;
        });
        if (text.trim().isEmpty() || text.length() > TextToSpeech.getMaxSpeechInputLength()) {
            finish("Speech passage is empty or exceeds the device's input limit");
            return;
        }
        try {
            QUEUE.execute(task);
        } catch (java.util.concurrent.RejectedExecutionException failure) {
            finish("The device speech queue is full");
        }
    }

    /** Only this bounded wait blocks the native caller; it checks cancellation between polls. */
    public synchronized int awaitStep() throws InterruptedException {
        if (state == 0 && !closed) wait(50);
        return state;
    }

    public synchronized String error() {
        return error;
    }

    public synchronized String path() {
        return state == 1 && !closed ? file.getAbsolutePath() : null;
    }

    /** Cancels queued/running work and unlinks its private file, including a successful result. */
    public synchronized void close() throws IOException {
        closed = true;
        task.cancel(true);
        QUEUE.remove(task);
        notifyAll();
        removeFile();
    }

    private synchronized void checkOpen() throws InterruptedException {
        if (closed || Thread.currentThread().isInterrupted()) throw new InterruptedException();
    }

    private synchronized void createFile(Context context) throws IOException, InterruptedException {
        checkOpen();
        file = File.createTempFile("stencil-speech-", ".wav", context.getCacheDir());
    }

    private void removeFile() throws IOException {
        File output = file;
        if (output != null && !output.delete() && output.exists()) {
            throw new IOException("Cannot remove the private speech file");
        }
    }

    private synchronized void finish(String failure) {
        error = failure;
        state = failure == null && !closed ? 1 : -1;
        notifyAll();
    }

    private static boolean local(Voice voice) {
        return voice != null && !voice.isNetworkConnectionRequired()
                && (voice.getFeatures() == null
                    || !voice.getFeatures().contains(TextToSpeech.Engine.KEY_FEATURE_NOT_INSTALLED));
    }

    private static Voice localVoice(TextToSpeech engine) {
        Voice preferred = engine.getVoice();
        if (local(preferred)) return preferred;
        Locale locale = preferred == null ? Locale.getDefault() : preferred.getLocale();
        Set<Voice> voices = engine.getVoices();
        Voice selected = null;
        if (voices != null) {
            for (Voice voice : voices) {
                if (!local(voice) || !locale.getLanguage().equals(voice.getLocale().getLanguage())) {
                    continue;
                }
                if (selected == null
                        || (!selected.getLocale().equals(locale) && voice.getLocale().equals(locale))
                        || (selected.getLocale().equals(locale) == voice.getLocale().equals(locale)
                            && voice.getName().compareTo(selected.getName()) < 0)) {
                    selected = voice;
                }
            }
        }
        return selected;
    }

    private void synthesize(Context context, String text) {
        TextToSpeech engine = null;
        String failure = null;
        try {
            checkOpen();
            CountDownLatch initialized = new CountDownLatch(1);
            int[] initStatus = {TextToSpeech.ERROR};
            engine = new TextToSpeech(context, status -> {
                initStatus[0] = status;
                initialized.countDown();
            });
            if (!initialized.await(15, TimeUnit.SECONDS)) {
                throw new IOException("Device speech initialization timed out");
            }
            checkOpen();
            if (initStatus[0] != TextToSpeech.SUCCESS) {
                throw new IOException("Device speech initialization failed");
            }
            Voice voice = localVoice(engine);
            if (voice == null || engine.setVoice(voice) != TextToSpeech.SUCCESS) {
                throw new IOException("No installed offline device voice is available");
            }
            CountDownLatch completed = new CountDownLatch(1);
            int[] synthesisStatus = {TextToSpeech.ERROR};
            if (engine.setOnUtteranceProgressListener(new UtteranceProgressListener() {
                @Override public void onStart(String id) {}
                @Override public void onDone(String id) {
                    synthesisStatus[0] = TextToSpeech.SUCCESS;
                    completed.countDown();
                }
                @Override public void onError(String id) {
                    completed.countDown();
                }
                @Override public void onError(String id, int code) {
                    synthesisStatus[0] = code;
                    completed.countDown();
                }
                @Override public void onStop(String id, boolean interrupted) {
                    completed.countDown();
                }
            }) != TextToSpeech.SUCCESS) {
                throw new IOException("Cannot observe device speech completion");
            }
            createFile(context);
            Bundle parameters = new Bundle();
            parameters.putString(TextToSpeech.Engine.KEY_FEATURE_EMBEDDED_SYNTHESIS, "true");
            checkOpen();
            if (engine.synthesizeToFile(text, parameters, file, "stencil-speech")
                    != TextToSpeech.SUCCESS) {
                throw new IOException("Device speech synthesis was rejected");
            }
            if (!completed.await(60, TimeUnit.SECONDS)) {
                throw new IOException("Device speech synthesis timed out");
            }
            checkOpen();
            if (synthesisStatus[0] != TextToSpeech.SUCCESS) {
                throw new IOException("Device speech synthesis failed (" + synthesisStatus[0] + ")");
            }
            if (file.length() == 0 || file.length() > MAX_BYTES) {
                throw new IOException("Device speech output is empty or exceeds 256 MiB");
            }
        } catch (InterruptedException interrupted) {
            failure = "Device speech synthesis was cancelled";
            // Clear the queue worker's interrupt before its engine teardown.
            Thread.interrupted();
        } catch (IOException | RuntimeException problem) {
            failure = problem.getMessage();
            if (failure == null) failure = "Device speech synthesis failed";
        } finally {
            try {
                if (engine != null) {
                    try {
                        engine.stop();
                    } finally {
                        engine.shutdown();
                    }
                }
            } catch (RuntimeException problem) {
                failure = "Cannot close the device speech engine";
            } finally {
                synchronized (this) {
                    if (failure != null || closed) {
                        try {
                            removeFile();
                        } catch (IOException problem) {
                            failure = problem.getMessage();
                        }
                    }
                    finish(failure);
                }
            }
        }
    }
}
