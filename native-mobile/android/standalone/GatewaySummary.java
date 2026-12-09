package org.tocministries.rdc.mobile;

final class GatewaySummary {
    private GatewaySummary() {}

    static String render(boolean online, long pending) {
        if (pending < 0 || pending > 9007199254740991L) throw new IllegalArgumentException();
        return (online ? "The gateway reported a connected relay. " : "The gateway reported no connected relay. ")
                + pending + (pending == 1 ? " pending operation." : " pending operations.");
    }
}
