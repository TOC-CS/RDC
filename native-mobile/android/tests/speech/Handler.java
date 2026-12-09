package android.os;
import java.util.ArrayDeque;
public final class Handler {
    private static final ArrayDeque<Runnable> now = new ArrayDeque<>(), later = new ArrayDeque<>();
    public Handler(Looper ignored) {}
    public boolean post(Runnable r) { return now.add(r); }
    public static long delay;
    public boolean postDelayed(Runnable r, long ms) { delay=ms; return later.add(r); }
    public void removeCallbacks(Runnable r) { now.remove(r); later.remove(r); }
    public static void drain() { while (!now.isEmpty()) now.remove().run(); }
    public static void timeout() { later.remove().run(); drain(); }
    public static boolean empty() { return now.isEmpty() && later.isEmpty(); }
}
