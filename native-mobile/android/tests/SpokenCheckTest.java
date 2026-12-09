package org.tocministries.rdc.mobile;

public final class SpokenCheckTest {
    private static void check(boolean outcome) {
        if (!outcome) throw new AssertionError();
    }

    public static void main(String[] args) {
        check(!new SpokenCheck(false, 10).deliver(true, true, 11));
        SpokenCheck failed = new SpokenCheck(true, 10);
        check(!failed.deliver(false, true, 11));
        check(!failed.deliver(true, true, 12));
        check(!new SpokenCheck(true, 10).deliver(true, true, 9));
        check(!new SpokenCheck(true, 10).deliver(true, false, 11));
        SpokenCheck fresh = new SpokenCheck(true, 10);
        check(fresh.deliver(true, true, 11));
        check(!fresh.deliver(true, true, 12));
        check(fresh.current(true, 10 + SpokenCheck.MAX_AGE_MS - 1));
        check(!fresh.current(true, 10 + SpokenCheck.MAX_AGE_MS));
        SpokenCheck hidden = new SpokenCheck(true, 10);
        check(hidden.deliver(true, true, 11));
        check(!hidden.current(false, 12));
        check(!hidden.current(true, 13));
        SpokenCheck stopped = new SpokenCheck(true, 10);
        stopped.cancel();
        check(!stopped.deliver(true, true, 11));
        SpokenCheck replaced = new SpokenCheck(true, 10);
        check(replaced.deliver(true, true, 11));
        replaced.cancel();
        check(!replaced.current(true, 12));
        System.out.println("Foreground opt-in, verified delivery, duplicate, expiry, pause, stop and replacement passed");
    }
}
