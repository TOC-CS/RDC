package org.tocministries.rdc.mobile;
import android.content.Context;
import android.os.Handler;
import android.speech.tts.*;

public final class SpeakerTest {
    static final AndroidSpeaker speaker = new AndroidSpeaker(new Context());
    static boolean current=true;
    static int unavailable, finished;
    static void check(boolean ok) { if(!ok) throw new AssertionError(); }
    static TextToSpeech start() {
        speaker.play("saved summary", () -> current ? 30000L : 0L, () -> unavailable++, () -> finished++);
        return TextToSpeech.last;
    }
    static void ready(TextToSpeech e) { e.ready.onInit(0); Handler.drain(); }
    static void released(TextToSpeech e) { check(e.releases==1 && e.stops==1); }
    public static void main(String[] args) {
        TextToSpeech.synchronous=true;
        TextToSpeech first=start();
        check(first.calls==0);
        ready(first);
        check(first.calls==1);
        first.callback.onDone(first.id); Handler.drain(); released(first);
        TextToSpeech.synchronous=false;
        TextToSpeech old=start(), next=start();
        ready(old); released(old); check(old.calls==0);
        current=false; ready(next); released(next); check(next.calls==0);
        current=true;
        TextToSpeech stopped=start(); speaker.stop(); ready(stopped); released(stopped);
        check(stopped.calls==0 && unavailable==0 && finished==4);
        for (Voice v:new Voice[]{new Voice(true,false),new Voice(false,true)}) {
            TextToSpeech e=start(); e.voice=v; ready(e); released(e); check(e.calls==0);
        }
        TextToSpeech delayed=start(); Handler.timeout(); ready(delayed); released(delayed);
        check(delayed.calls==0 && unavailable==3);
        TextToSpeech error=start(); error.result=-1; ready(error); released(error);
        TextToSpeech timed=start(); ready(timed); Handler.timeout(); released(timed);
        TextToSpeech live=start(); ready(live);
        timed.callback.onError(timed.id); Handler.drain();
        check(live.calls==1 && live.releases==0 && unavailable==4);
        current=false; live.callback.onStart(live.id); Handler.drain(); released(live);
        speaker.stop();
        check(finished==10 && unavailable==4 && Handler.empty());
        // The check returns at tap + 29 seconds. Its unstarted speech has one second left.
        current=true;
        SpokenCheck ticket=new SpokenCheck(true, 100);
        check(ticket.deliver(true,true,29100));
        speaker.play("saved summary", () -> ticket.remainingMs(true,29100), () -> unavailable++, () -> finished++);
        TextToSpeech queued=TextToSpeech.last;
        ready(queued);
        check(queued.calls==1);
        if (Handler.delay!=1000) throw new AssertionError("expected 1000 ms left, scheduled "+Handler.delay);
        Handler.timeout(); released(queued);
        queued.callback.onStart(queued.id); Handler.drain();
        check(Handler.empty());
        long[] now={29500};
        SpokenCheck fresh=new SpokenCheck(true,0);
        speaker.play("saved summary", () -> fresh.remainingMs(true,now[0]), () -> unavailable++, () -> finished++);
        TextToSpeech speaking=TextToSpeech.last;
        check(Handler.delay==500);
        now[0]=29999;
        ready(speaking);
        check(Handler.delay==1);
        speaking.callback.onStart("wrong"); Handler.drain();
        check(Handler.delay==1);
        speaking.callback.onStart(speaking.id); Handler.drain();
        check(Handler.delay==30000 && speaking.releases==0);
        now[0]=30000;
        speaking.callback.onStart(speaking.id); Handler.drain();
        check(speaking.releases==0);
        Handler.timeout(); released(speaking);
        check(Handler.empty());
        now[0]=29999;
        SpokenCheck late=new SpokenCheck(true,0);
        speaker.play("saved summary", () -> late.remainingMs(true,now[0]), () -> unavailable++, () -> finished++);
        TextToSpeech stale=TextToSpeech.last; ready(stale);
        now[0]=30000;
        stale.callback.onStart(stale.id); Handler.drain(); released(stale);
        check(Handler.empty() && unavailable==4 && finished==13);
        System.out.println("Fake engine passed initialization, cancellation, expiry, voice selection, errors and cleanup");
    }
}
