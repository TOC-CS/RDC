package org.tocministries.rdc;

import java.nio.ByteBuffer;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.CodingErrorAction;
import java.nio.charset.StandardCharsets;

/** In-process rendering for a trusted host. No device dispatch or permission decisions. */
public final class MobileStatus {
    static { System.loadLibrary("rdc_mobile_status_jni"); }
    private MobileStatus() {}

    public static final int APP_PRESENCE=1, DEVICE_REACHABLE=2;
    public static final int ALLOWED=1, DENIED=2, CONFIRM=3, AMBIGUOUS=4, UNSUPPORTED=5;
    public static final int ABSENT=0, PENDING=1, UNKNOWN=2, FAILED=3, VERIFIED_FALSE=4, VERIFIED_TRUE=5;

    public static final class Reply {
        public final int code;
        public final String text;
        private Reply(int code, String text) { this.code = code; this.text = text; }
    }

    public static byte[] binding(byte[] principal, byte[] target, byte[] original, int kind) {
        if (principal == null || principal.length != 32 || target == null || target.length != 32
                || original == null || original.length != 16 || (kind != APP_PRESENCE && kind != DEVICE_REACHABLE))
            throw new IllegalArgumentException("Invalid status binding");
        byte[] b = new byte[81];
        System.arraycopy(principal, 0, b, 0, 32);
        System.arraycopy(target, 0, b, 32, 32);
        System.arraycopy(original, 0, b, 64, 16);
        b[80] = (byte)kind;
        return b;
    }

    /** Use the same elapsed clock for both times. Do not mutate inputs during this call. */
    public static Reply render(long nowMs, long deadlineMs, byte[] request, byte[] observed,
                               int access, int state, boolean cancelled) {
        byte[] bytes = project(nowMs, deadlineMs, request, observed, access, state, cancelled);
        if (bytes == null || bytes.length == 0) return new Reply(0, "");
        try {
            String text = StandardCharsets.UTF_8.newDecoder()
                    .onMalformedInput(CodingErrorAction.REPORT)
                    .onUnmappableCharacter(CodingErrorAction.REPORT)
                    .decode(ByteBuffer.wrap(bytes, 1, bytes.length - 1))
                    .toString();
            return new Reply(bytes[0] & 255, text);
        } catch (CharacterCodingException e) {
            return new Reply(0, "");
        }
    }

    /** A relay snapshot from a successful gateway check. Invalid counts return null. */
    public static native String gatewaySummary(boolean online, long pending);

    private static native byte[] project(long nowMs, long deadlineMs, byte[] request,
                                         byte[] observed, int access, int state, boolean cancelled);
}
