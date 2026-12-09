package org.tocministries.rdc.mobile;

// Run with classes.jar but an empty native library path.
public final class MissingLibraryTest {
    public static void main(String[] args) {
        for (int attempt = 0; attempt < 2; ++attempt) {
            try {
                GatewaySummary.render(true, 1);
                throw new AssertionError("Unexpected result without the library");
            } catch (IllegalStateException expected) {
                // MainActivity handles this failure and restores its controls.
            }
        }
        System.out.println("Initial and subsequent missing-library calls reported unavailability");
    }
}
