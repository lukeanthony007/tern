package so.stencil.platform;

/** Host-JVM tests for the actual mailbox used by the Android speech listener. */
public final class SpeechRecognitionStateTest {
    public static void main(String[] args) throws Exception {
        voiceSamplesCoalesceWithoutLosingPhases();
        levelsAreFiniteAndBounded();
        cancellationDiscardsLateCallbacks();
        finalResultsAreBoundedAndImmutable();
    }

    private static void voiceSamplesCoalesceWithoutLosingPhases() throws Exception {
        SpeechRecognitionState state = new SpeechRecognitionState();
        state.ready();
        state.hearing(0);
        state.hearing(7);
        equal(2, state.awaitStep());
        equal(3, state.awaitStep());
        closeTo(0.75f, state.level());
        // An old microphone level must not appear after processing starts.
        state.hearing(4);
        state.processing();
        equal(4, state.awaitStep());
        state.finish("  recognized words  ", null);
        equal(1, state.awaitStep());
        equal("recognized words", state.text());
    }

    private static void levelsAreFiniteAndBounded() throws Exception {
        SpeechRecognitionState state = new SpeechRecognitionState();
        state.hearing(-100);
        equal(3, state.awaitStep());
        closeTo(0, state.level());
        state.hearing(100);
        state.hearing(Float.NaN);
        state.hearing(Float.POSITIVE_INFINITY);
        state.hearing(Float.NEGATIVE_INFINITY);
        equal(3, state.awaitStep());
        closeTo(1, state.level());
        state.finish(null, null);
        equal(1, state.awaitStep());
    }

    private static void cancellationDiscardsLateCallbacks() throws Exception {
        SpeechRecognitionState state = new SpeechRecognitionState();
        state.ready();
        state.hearing(5);
        state.close();
        state.ready();
        state.processing();
        state.hearing(8);
        state.finish("late words must never be sent", null);
        state.finish(null, "late engine error");
        equal(1, state.awaitStep());
        equal(null, state.text());
        equal(null, state.error());
        if (state.active()) throw new AssertionError("cancelled microphone remained active");
    }

    private static void finalResultsAreBoundedAndImmutable() throws Exception {
        SpeechRecognitionState state = new SpeechRecognitionState();
        state.finish("accepted", null);
        state.finish("stale replacement", null);
        state.finish(null, "stale error");
        state.ready();
        state.hearing(3);
        equal(1, state.awaitStep());
        equal("accepted", state.text());
        equal(null, state.error());

        state = new SpeechRecognitionState();
        state.finish(new String(new char[16385]).replace('\0', 'a'), null);
        equal(-1, state.awaitStep());
        equal(null, state.text());
        if (state.error() == null) throw new AssertionError("oversized speech had no error");

        state = new SpeechRecognitionState();
        String atLimit = new String(new char[16384]).replace('\0', 'a');
        state.finish(atLimit, null);
        equal(1, state.awaitStep());
        equal(atLimit, state.text());

        state = new SpeechRecognitionState();
        state.finish(" \n\t ", null);
        equal(1, state.awaitStep());
        equal(null, state.text());

        state = new SpeechRecognitionState();
        state.finish("must not escape a failed recognition", "microphone blocked");
        equal(-1, state.awaitStep());
        equal(null, state.text());
        equal("microphone blocked", state.error());
    }

    private static void equal(Object expected, Object actual) {
        if (expected == null ? actual != null : !expected.equals(actual)) {
            throw new AssertionError("expected " + expected + ", got " + actual);
        }
    }

    private static void closeTo(float expected, float actual) {
        if (!Float.isFinite(actual) || Math.abs(expected - actual) > 0.00001f) {
            throw new AssertionError("expected level " + expected + ", got " + actual);
        }
    }
}
