package org.tocministries.rdc.mobile;

/** One foreground request. All methods run on the activity's main thread. */
final class SpokenCheck {
    // Bound the delay between an explicit tap and the start of audio.
    static final long MAX_AGE_MS = 30_000L;
    private final long started;
    private boolean active;
    private boolean delivered;

    SpokenCheck(boolean requested, long now) {
        started = now;
        active = requested && now >= 0;
    }

    void cancel() { active = false; }

    boolean current(boolean foreground, long now) {
        if (!foreground || now < started || now - started >= MAX_AGE_MS) cancel();
        return active;
    }

    long remainingMs(boolean foreground, long now) {
        return current(foreground, now) ? MAX_AGE_MS - (now - started) : 0L;
    }

    boolean deliver(boolean verifiedSummary, boolean foreground, long now) {
        if (delivered) return false;
        delivered = true;
        if (!verifiedSummary) cancel();
        return current(foreground, now);
    }
}
