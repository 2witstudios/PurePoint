#if os(macOS)
import AppKit
import Foundation
import ServiceManagement
import Testing

@testable import PurePoint

@MainActor
struct LaunchAtLoginTests {
    /// macOS's list of login items, for one app.
    private final class Items {
        var status = SMAppService.Status.notRegistered
        var refuses = false
        var registered = 0

        var service: LaunchAtLogin.Service {
            .init(
                status: { self.status },
                register: {
                    if self.refuses { throw CocoaError(.fileWriteNoPermission) }
                    self.registered += 1
                    self.status = .enabled
                },
                unregister: { self.status = .notRegistered })
        }
    }

    private func withDefaults(_ body: (UserDefaults) throws -> Void) throws {
        let suite = "LaunchAtLoginTests.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        try body(defaults)
    }

    @Test func givenAChoiceShouldTellMacOSAndSayWhatItSays() {
        let items = Items()
        let login = LaunchAtLogin(service: items.service, defaults: UserDefaults(suiteName: "LaunchAtLoginTests")!)
        #expect(!login.isOn)
        login.choose(true)
        #expect(login.isOn && items.status == .enabled)
        // Turned off in System Settings.
        items.status = .notRegistered
        login.refresh()
        #expect(!login.isOn)
    }

    @Test func givenARefusalShouldSayWhyAndStayOff() {
        let items = Items()
        items.refuses = true
        let login = LaunchAtLogin(service: items.service, defaults: UserDefaults(suiteName: "LaunchAtLoginTests")!)
        login.choose(true)
        #expect(!login.isOn && login.failure != nil)
        items.status = .requiresApproval
        login.choose(true)
        #expect(login.isOn && login.failure == nil)
    }

    @Test func givenTheOldChoiceShouldDoItOnce() throws {
        for (old, registered) in [(true, 1), (false, 0), (nil, 0)] as [(Bool?, Int)] {
            try withDefaults { defaults in
                if let old { defaults.set(old, forKey: LaunchAtLogin.oldKey) }
                let items = Items()
                let login = LaunchAtLogin(service: items.service, defaults: defaults)
                login.takeOver()
                #expect(items.registered == registered)
                #expect(defaults.object(forKey: LaunchAtLogin.oldKey) == nil)
                login.choose(false)
                login.takeOver()
                #expect(items.registered == registered)
            }
        }
    }

    @Test func givenTheOldChoiceThatFailedShouldTryAgainUntilSomebodyChooses() throws {
        try withDefaults { defaults in
            defaults.set(true, forKey: LaunchAtLogin.oldKey)
            let items = Items()
            items.refuses = true
            let login = LaunchAtLogin(service: items.service, defaults: defaults)
            login.takeOver()
            #expect(login.failure != nil && defaults.bool(forKey: LaunchAtLogin.oldKey))
            items.refuses = false
            login.takeOver()
            #expect(items.registered == 1 && defaults.object(forKey: LaunchAtLogin.oldKey) == nil)

            defaults.set(true, forKey: LaunchAtLogin.oldKey)
            login.choose(false)
            login.takeOver()
            #expect(items.registered == 1 && !login.isOn)
        }
    }

    @Test func givenRunningAgentsQuittingShouldAskUntilToldNotTo() throws {
        try withDefaults { defaults in
            let delegate = PurePointApplicationDelegate()
            delegate.defaults = defaults
            var (agents, leaves, answer) = (0, false, (quits: false, asksAgain: false))
            var asked: [Int] = []
            delegate.runningAgents = { agents }
            delegate.isReplacedOrLoggingOut = { leaves }
            delegate.confirmStoppingAgents = { asked.append($0); return answer }
            var said = 0
            delegate.saysItQuits = { said += 1 }
            func quit() -> NSApplication.TerminateReply { delegate.applicationShouldTerminate(.shared) }

            #expect(quit() == .terminateNow)
            agents = 2
            leaves = true
            #expect(quit() == .terminateNow)
            #expect(asked.isEmpty && said == 2)
            leaves = false
            // Not to be asked again counts only with a yes.
            #expect(quit() == .terminateCancel)
            #expect(said == 2, "a quit that was cancelled isn't one")
            answer = (true, true)
            #expect(quit() == .terminateNow)
            answer = (true, false)
            #expect(quit() == .terminateNow)
            #expect(quit() == .terminateNow)
            #expect(asked == [2, 2, 2] && said == 5)
        }
    }

    @Test func theQuestionCountsTheAgents() {
        #expect(PurePointApplicationDelegate.quitTitle(1) == "Quit PurePoint and stop 1 agent?")
        #expect(PurePointApplicationDelegate.quitTitle(3) == "Quit PurePoint and stop 3 agents?")
    }
}
#endif
