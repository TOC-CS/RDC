import java.nio.charset.StandardCharsets;
import org.tocministries.rdc.MobileStatus;

public final class NativeReplyCheck {
    private static int passed;
    private static int failed;

    private static void require(String name, byte[] nativeReply, int code, String text) {
        // The fixture JNI library echoes the request as the native reply.
        MobileStatus.Reply actual = MobileStatus.render(1, 2, nativeReply, null, 1, 0, false);
        if (actual.code != code || !actual.text.equals(text)) {
            failed++;
            System.err.println(name + ": expected code " + code + " and text [" + text
                    + "], got " + actual.code + " and [" + actual.text + "]");
        } else {
            passed++;
        }
    }

    private static byte[] reply(int code, String text) {
        byte[] body = text.getBytes(StandardCharsets.UTF_8);
        byte[] bytes = new byte[1 + body.length];
        bytes[0] = (byte) code;
        System.arraycopy(body, 0, bytes, 1, body.length);
        return bytes;
    }

    public static void main(String[] args) {
        require("null", null, 0, "");
        require("zero length", new byte[0], 0, "");
        require("code only", new byte[] {2}, 2, "");
        require("ASCII", reply(12, "Device reachable."), 12, "Device reachable.");
        require("unsigned code and Unicode", reply(254, "Caf\u00e9 \uD83D\uDCF1"), 254, "Caf\u00e9 \uD83D\uDCF1");
        require("valid replacement character", reply(12, "\uFFFD"), 12, "\uFFFD");
        require("invalid continuation", new byte[] {12, (byte) 0xc3, 0x28}, 0, "");
        require("truncated after valid prefix", new byte[] {12, 0x41, (byte) 0xe2, (byte) 0x82}, 0, "");
        System.out.println("Native reply cases passed: " + passed + ", failed: " + failed);
        if (failed != 0) throw new AssertionError("Native reply decoding failed");
    }
}
