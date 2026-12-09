package android.speech.tts;
import android.content.Context;
import java.util.*;
public final class TextToSpeech {
    public static final int SUCCESS=0, QUEUE_FLUSH=0;
    public static final class Engine { public static final String KEY_FEATURE_NOT_INSTALLED="missing"; }
    public interface OnInitListener { void onInit(int result); }
    public static TextToSpeech last;
    public static boolean synchronous;
    public final OnInitListener ready;
    public UtteranceProgressListener callback;
    public Voice voice = new Voice(false,false);
    public int calls, stops, releases, result;
    public String id;
    public TextToSpeech(Context c, OnInitListener init) {
        last=this; ready=init;
        if (synchronous) init.onInit(SUCCESS);
    }
    public Voice getDefaultVoice() { return voice; }
    public Set<Voice> getVoices() { return Collections.singleton(voice); }
    public int setVoice(Voice v) { voice=v; return SUCCESS; }
    public Voice getVoice() { return voice; }
    public int setOnUtteranceProgressListener(UtteranceProgressListener l) { callback=l; return SUCCESS; }
    public int speak(CharSequence text, int mode, Object params, String utterance) {
        if (!"saved summary".contentEquals(text)) throw new AssertionError();
        calls++; id=utterance; return result;
    }
    public int stop() { stops++; return SUCCESS; }
    public void shutdown() { releases++; }
}
