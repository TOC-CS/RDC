import Darwin
import Foundation
import LocalAuthentication

@main
struct RDCAuthorization {
    static func main() async {
        let status: Int32

        if #available(macOS 14.0, *) {
            status = await authenticate()
        } else {
            status = EXIT_FAILURE
        }

        Darwin.exit(status)
    }

    @available(macOS 14.0, *)
    private static func authenticate() async -> Int32 {
        guard CommandLine.arguments.count == 2 else {
            return EXIT_FAILURE
        }

        let argument = CommandLine.arguments[1]
        guard !argument.isEmpty,
              argument.utf8.allSatisfy({ (48...57).contains($0) }),
              let minutes = Int(argument),
              (15...480).contains(minutes) else {
            return EXIT_FAILURE
        }

        let reason = "Authorize RDC mouse and keyboard control on this Mac for \(minutes) minutes."
        let context = LAContext()
        context.touchIDAuthenticationAllowableReuseDuration = 0
        defer {
            context.invalidate()
        }

        guard context.canEvaluatePolicy(.deviceOwnerAuthentication, error: nil) else {
            return EXIT_FAILURE
        }

        do {
            let authenticated = try await context.evaluatePolicy(
                .deviceOwnerAuthentication,
                localizedReason: reason
            )
            return authenticated ? EXIT_SUCCESS : EXIT_FAILURE
        } catch {
            return EXIT_FAILURE
        }
    }
}
