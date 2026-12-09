package android.speech.tts;
import java.util.*;
public final class Voice {
    public final boolean network, missing;
    public Voice(boolean network, boolean missing) { this.network=network; this.missing=missing; }
    public boolean isNetworkConnectionRequired() { return network; }
    public Locale getLocale() { return Locale.US; }
    public String getName() { return "fixture"; }
    public Set<String> getFeatures() {
        return missing ? Collections.singleton(TextToSpeech.Engine.KEY_FEATURE_NOT_INSTALLED) : Collections.emptySet();
    }
}
