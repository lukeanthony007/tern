package so.stencil.platform;

/** Bounded worker mailbox: two phase bits, one latest voice sample, one final result. */
final class SpeechRecognitionState {
    private static final int MAX_TEXT = 16384;
    private int state;
    private int pending;
    private boolean closed;
    private float level;
    private float reportedLevel;
    private String text;
    private String error;

    synchronized boolean active() {
        return !closed && state == 0;
    }

    synchronized void ready() {
        if (!active()) return;
        pending |= 1;
        notifyAll();
    }

    synchronized void hearing(float rms) {
        if (!active() || !Float.isFinite(rms)) return;
        level = Math.max(0, Math.min(1, (rms + 2) / 12));
        pending |= 2;
        notifyAll();
    }

    synchronized void processing() {
        if (!active()) return;
        pending = (pending & ~2) | 4;
        notifyAll();
    }

    synchronized void finish(String result, String failure) {
        if (!active()) return;
        pending &= ~2;
        if (failure == null && result != null) {
            if (result.length() > MAX_TEXT) {
                failure = "Speech was too long; try a shorter utterance";
            } else {
                result = result.trim();
                if (result.isEmpty()) result = null;
            }
        }
        text = failure == null ? result : null;
        error = failure;
        state = failure == null ? 1 : -1;
        notifyAll();
    }

    synchronized int awaitStep() throws InterruptedException {
        if (state == 0 && pending == 0 && !closed) wait(50);
        if ((pending & 1) != 0) {
            pending &= ~1;
            return 2;
        }
        if ((pending & 2) != 0) {
            pending &= ~2;
            reportedLevel = level;
            return 3;
        }
        if ((pending & 4) != 0) {
            pending &= ~4;
            return 4;
        }
        return closed ? 1 : state;
    }

    synchronized float level() { return reportedLevel; }
    synchronized String text() { return text; }
    synchronized String error() { return error; }

    synchronized void close() {
        closed = true;
        pending = 0;
        text = null;
        notifyAll();
    }
}
