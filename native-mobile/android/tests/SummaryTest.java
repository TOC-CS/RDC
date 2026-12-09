package org.tocministries.rdc.mobile;

public final class SummaryTest {
    public static void main(String[] args) {
        if (!GatewaySummary.render(true, 1).equals("The gateway reported a connected relay. 1 pending operation."))
            throw new AssertionError();
        if (!GatewaySummary.render(false, 0).equals("The gateway reported no connected relay. 0 pending operations."))
            throw new AssertionError();
        if (!GatewaySummary.render(true, 9007199254740991L).endsWith("9007199254740991 pending operations."))
            throw new AssertionError();
        try {
            GatewaySummary.render(true, -1);
            throw new AssertionError();
        } catch (IllegalArgumentException expected) {}
        System.out.println("Android relay summary checks passed");
    }
}
