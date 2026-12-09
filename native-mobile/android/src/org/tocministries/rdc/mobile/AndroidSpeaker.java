package org.tocministries.rdc.mobile;

import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.speech.tts.TextToSpeech;
import android.speech.tts.UtteranceProgressListener;
import android.speech.tts.Voice;

import java.util.Locale;
import java.util.Set;
import java.util.function.LongSupplier;

final class AndroidSpeaker {
    private static final long INIT_TIMEOUT_MS = 10000L;
    private static final long SPEECH_TIMEOUT_MS = 30000L;

    private final Context appContext;
    private final Handler main = new Handler(Looper.getMainLooper());
    private Session current;
    private int utteranceIds;

    AndroidSpeaker(Context context) {
        appContext = context.getApplicationContext();
    }

    void play(String summary, LongSupplier remaining, Runnable unavailable, Runnable finished) {
        stop();
        Session s = new Session(summary, remaining, unavailable, finished,
                "rdc-" + (++utteranceIds));
        current = s;
        try {
            s.tts = new TextToSpeech(appContext,
                    status -> main.post(() -> initialized(s, status)));
        } catch (RuntimeException e) {
            fail(s);
            return;
        }
        long left = remainingMs(s.remaining);
        if (left == 0) {
            finish(s);
        } else {
            main.postDelayed(s.initTimeout, Math.min(left, INIT_TIMEOUT_MS));
        }
    }

    void stop() {
        if (current != null) {
            finish(current);
        }
    }

    private void initialized(Session s, int status) {
        if (!isCurrent(s) || s.initHandled) {
            return;
        }
        s.initHandled = true;
        main.removeCallbacks(s.initTimeout);

        if (status != TextToSpeech.SUCCESS || s.tts == null) {
            fail(s);
            return;
        }

        TextToSpeech tts = s.tts;
        try {
            Voice voice = chooseVoice(tts);
            if (voice == null
                    || tts.setVoice(voice) != TextToSpeech.SUCCESS
                    || !usable(tts.getVoice())
                    || tts.setOnUtteranceProgressListener(progress(s))
                    != TextToSpeech.SUCCESS) {
                fail(s);
                return;
            }
        } catch (RuntimeException e) {
            fail(s);
            return;
        }

        if (!isCurrent(s)) {
            return;
        }
        long left = remainingMs(s.remaining);
        if (left == 0) {
            finish(s);
            return;
        }
        if (!isCurrent(s)) {
            return;
        }

        // Arm before calling the engine. A slow enqueue must not renew the tap deadline.
        s.queued = true;
        main.postDelayed(s.startTimeout, left);
        int result;
        try {
            result = tts.speak(s.summary, TextToSpeech.QUEUE_FLUSH, null,
                    s.utteranceId);
        } catch (RuntimeException e) {
            fail(s);
            return;
        }
        if (result != TextToSpeech.SUCCESS) {
            fail(s);
            return;
        }
    }

    private UtteranceProgressListener progress(Session s) {
        return new UtteranceProgressListener() {
            @Override
            public void onStart(String id) {
                main.post(() -> {
                    if (!validUtterance(s, id) || s.started) return;
                    if (remainingMs(s.remaining) == 0) {
                        finish(s);
                        return;
                    }
                    s.started = true;
                    main.removeCallbacks(s.startTimeout);
                    main.postDelayed(s.speechTimeout, SPEECH_TIMEOUT_MS);
                });
            }

            @Override
            public void onDone(String id) {
                main.post(() -> {
                    if (validUtterance(s, id)) {
                        finish(s);
                    }
                });
            }

            @Override
            public void onError(String id) {
                main.post(() -> {
                    if (validUtterance(s, id)) {
                        fail(s);
                    }
                });
            }

            @Override
            public void onError(String id, int errorCode) {
                onError(id);
            }

            @Override
            public void onStop(String id, boolean interrupted) {
                main.post(() -> {
                    if (validUtterance(s, id)) {
                        finish(s);
                    }
                });
            }
        };
    }

    private boolean validUtterance(Session s, String id) {
        return isCurrent(s) && s.queued && s.utteranceId.equals(id);
    }

    private void initTimedOut(Session s) {
        if (isCurrent(s) && !s.initHandled) {
            fail(s);
        }
    }

    private void speechTimedOut(Session s) {
        if (isCurrent(s) && s.queued) {
            finish(s);
        }
    }

    private boolean isCurrent(Session s) {
        return current == s && !s.done;
    }

    private static long remainingMs(LongSupplier supplier) {
        if (supplier == null) {
            return 0L;
        }
        try {
            return Math.max(0L, supplier.getAsLong());
        } catch (RuntimeException e) {
            return 0L;
        }
    }

    private void finish(Session s) {
        if (!isCurrent(s)) {
            return;
        }
        current = null;
        s.done = true;
        release(s);
        clear(s);
    }

    private void fail(Session s) {
        if (!isCurrent(s)) {
            return;
        }
        boolean notify = remainingMs(s.remaining) > 0;
        Runnable action = s.unavailable;
        current = null;
        s.done = true;
        release(s);
        clear(s);
        if (action != null && notify) {
            try {
                action.run();
            } catch (RuntimeException ignored) {
            }
        }
    }

    private void clear(Session s) {
        s.summary = null;
        s.remaining = null;
        s.unavailable = null;
        Runnable finished = s.finished;
        s.finished = null;
        finished.run();
    }

    private void release(Session s) {
        main.removeCallbacks(s.initTimeout);
        main.removeCallbacks(s.startTimeout);
        main.removeCallbacks(s.speechTimeout);
        TextToSpeech tts = s.tts;
        s.tts = null;
        if (tts == null) {
            return;
        }
        try {
            tts.stop();
        } catch (RuntimeException ignored) {
        }
        try {
            tts.shutdown();
        } catch (RuntimeException ignored) {
        }
    }

    private static Voice chooseVoice(TextToSpeech tts) {
        Voice preferred = tts.getDefaultVoice();
        if (usable(preferred)) {
            return preferred;
        }

        Set<Voice> voices = tts.getVoices();
        if (voices == null) {
            return null;
        }

        Voice best = null;
        String bestKey = null;
        for (Voice candidate : voices) {
            if (!usable(candidate)) {
                continue;
            }
            String key = voiceKey(candidate);
            if (bestKey == null || key.compareTo(bestKey) < 0) {
                best = candidate;
                bestKey = key;
            }
        }
        return best;
    }

    private static boolean usable(Voice voice) {
        if (voice == null || voice.isNetworkConnectionRequired()) {
            return false;
        }
        Locale locale = voice.getLocale();
        if (locale == null
                || !"en".equalsIgnoreCase(locale.getLanguage())) {
            return false;
        }
        Set<String> features = voice.getFeatures();
        return features != null && !features.contains(
                TextToSpeech.Engine.KEY_FEATURE_NOT_INSTALLED);
    }

    private static String voiceKey(Voice voice) {
        String name = voice.getName();
        return (name == null ? "" : name) + "|"
                + voice.getLocale().toLanguageTag();
    }

    private final class Session {
        final String utteranceId;
        final Runnable initTimeout;
        final Runnable startTimeout;
        final Runnable speechTimeout;
        String summary;
        LongSupplier remaining;
        Runnable unavailable;
        Runnable finished;
        TextToSpeech tts;
        boolean initHandled;
        boolean queued;
        boolean started;
        boolean done;

        Session(String summary, LongSupplier remaining,
                Runnable unavailable, Runnable finished, String utteranceId) {
            this.summary = summary;
            this.remaining = remaining;
            this.unavailable = unavailable;
            this.finished = finished;
            this.utteranceId = utteranceId;
            initTimeout = () -> initTimedOut(this);
            startTimeout = () -> {
                if (isCurrent(this) && queued && !started) finish(this);
            };
            speechTimeout = () -> speechTimedOut(this);
        }
    }
}
