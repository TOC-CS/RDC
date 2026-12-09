enum LocalVersion {
    static func message(version: String?, build: String?) -> String {
        guard
            let version,
            let build,
            isValidVersion(version),
            isValidBuild(build)
        else {
            return "The RDC Mobile version could not be verified."
        }

        return "RDC Mobile version \(version), build \(build)."
    }

    private static func isValidVersion(_ value: String) -> Bool {
        var componentCount = 1
        var digitCount = 0

        for byte in value.utf8 {
            if byte == 46 {
                guard digitCount >= 1, componentCount < 3 else {
                    return false
                }
                componentCount += 1
                digitCount = 0
            } else if byte >= 48 && byte <= 57 {
                digitCount += 1
                guard digitCount <= 4 else {
                    return false
                }
            } else {
                return false
            }
        }

        return digitCount >= 1
    }

    private static func isValidBuild(_ value: String) -> Bool {
        var digitCount = 0

        for byte in value.utf8 {
            guard byte >= 48 && byte <= 57 else {
                return false
            }

            digitCount += 1
            guard digitCount <= 9 else {
                return false
            }
        }

        return digitCount >= 1
    }
}

#if os(iOS)
import AppIntents
import Foundation

struct CheckRDCVersionIntent: AppIntent {
    static var title: LocalizedStringResource = "Check RDC Version"
    static var description = IntentDescription(
        "Reports the installed RDC Mobile app version and build."
    )
    static var openAppWhenRun = false
    static var authenticationPolicy: IntentAuthenticationPolicy = .requiresLocalDeviceAuthentication

    func perform() async throws -> some IntentResult & ReturnsValue<String> & ProvidesDialog {
        let version = Bundle.main.object(
            forInfoDictionaryKey: "CFBundleShortVersionString"
        ) as? String
        let build = Bundle.main.object(
            forInfoDictionaryKey: "CFBundleVersion"
        ) as? String
        let message = LocalVersion.message(version: version, build: build)

        return .result(
            value: message,
            dialog: IntentDialog("\(message)")
        )
    }
}

struct RDCVersionShortcuts: AppShortcutsProvider {
    static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: CheckRDCVersionIntent(),
            phrases: [
                "Check \(.applicationName) version"
            ],
            shortTitle: "Check RDC Version",
            systemImageName: "info.circle"
        )
    }
}
#endif
