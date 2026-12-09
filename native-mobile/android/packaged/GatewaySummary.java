package org.tocministries.rdc.mobile;

final class GatewaySummary {
    private GatewaySummary() {}

    static String render(boolean online, long pending) {
        final String message;
        try {
            message = org.tocministries.rdc.MobileStatus.gatewaySummary(online, pending);
        } catch (LinkageError unavailable) {
            throw new IllegalStateException("Status library unavailable", unavailable);
        }
        if (message == null || message.isEmpty()) throw new IllegalArgumentException();
        return message;
    }
}
