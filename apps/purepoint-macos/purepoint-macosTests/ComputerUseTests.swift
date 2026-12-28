import Foundation
import Testing

@testable import PurePoint

/// Settings › Computer use (HAND-5.7). The Windows app's counterpart is SettingsComputerUseView.test.tsx.
@MainActor
struct ComputerUseTests {
    private static func reply(_ trust: String, rules: String = "", tools: String = "") throws -> DaemonResponse {
        let line = #"{"type":"computer_trust","trust":"\#(trust)","rules":[\#(rules)],"tools":[\#(tools)]}"#
        return try JSONDecoder().decode(DaemonResponse.self, from: Data(line.utf8))
    }

    private static let always = #"""
        {"kept":{"id":"cr-1","rule":{"answer":"allow","about":{"what":"send"},"until":"2026-12-31T18:00:00Z","times":1},
         "said_of":{"who":{"role":"reviewer"}}},"about":"send in “Mail”","whose":"an agent in the role “reviewer”"}
        """#
    private static let never =
        #"{"kept":{"id":"cr-2","rule":{"answer":"never","about":{"what":"delete"}}},"about":"delete anywhere","whose":"every agent"}"#

    private func json(_ request: DaemonRequest) throws -> [String: String] {
        try JSONDecoder().decode([String: String].self, from: JSONEncoder().encode(request))
    }

    @Test func theRequestsSayWhatTheDaemonReads() throws {
        #expect(try json(.computerTrust) == ["type": "computer_trust"])
        #expect(try json(.computerTrustSet(.ask)) == ["type": "computer_trust_set", "trust": "ask"])
        #expect(try json(.computerRuleRemove(id: "cr-1")) == ["type": "computer_rule_remove", "id": "cr-1"])
    }

    @Test func aRuleIsWrittenAsTheDaemonReadsIt() throws {
        struct Sent: Decodable, Equatable {
            struct Rule: Decodable, Equatable { let answer: String; let about: [String: String] }
            let type: String
            let rule: Rule
        }
        let notes = NewComputerRule.Place.app(id: "com.apple.Notes", name: "Notes")
        for (rule, answer, about) in [
            (NewComputerRule(answer: .ask, what: .send, place: .anywhere), "ask", ["what": "send"]),
            (NewComputerRule(answer: .ask, what: .signIn, place: notes), "ask", ["what": "sign_in", "app": "com.apple.Notes", "app_name": "Notes"]),
            (NewComputerRule(answer: .never, what: .keep, place: .anywhere), "never", ["what": "keep"]),
            (NewComputerRule(answer: .never, what: nil, place: notes), "never", ["app": "com.apple.Notes", "app_name": "Notes"]),
        ] {
            let sent = try JSONDecoder().decode(Sent.self, from: JSONEncoder().encode(DaemonRequest.computerRuleAdd(rule)))
            #expect(sent == Sent(type: "computer_rule_add", rule: .init(answer: answer, about: about)))
        }
    }

    @Test func neverAskMeIsReadAndSent() async throws {
        var on = false
        var sent: [DaemonRequest] = []
        let state = ComputerUseState { request in
            sent.append(request)
            if case .neverAskSet(let chosen) = request { on = chosen }
            let line = #"{"type":"computer_trust","trust":"ask","rules":[],"tools":[],"never_ask":\#(on)}"#
            return try JSONDecoder().decode(DaemonResponse.self, from: Data(line.utf8))
        }
        await state.load()
        #expect(state.current?.neverAsk == false)
        await state.neverAsk(true)
        #expect(state.current?.neverAsk == true)
        let request = try JSONEncoder().encode(#require(sent.last))
        #expect(String(decoding: request, as: UTF8.self).contains(#""on":true"#))
        await state.neverAsk(false)
        #expect(state.current?.neverAsk == false)
    }

    @Test func neverAskMeSaysSinceWhenAndFromWhere() throws {
        for (device, from) in [(#","device":"Pocket"}"#, "“Pocket”"), ("}", "this Mac")] {
            let line = #"{"trust":"ask","rules":[],"tools":[],"never_ask":true,"never_ask_since":{"at":1798740000\#(device)}"#
            let use = try JSONDecoder().decode(ComputerUse.self, from: Data(line.utf8))
            let says = try #require(use.neverAskSince).says(on: "this Mac")
            #expect(says.hasPrefix("On since ") && says.contains("2026") && says.hasSuffix("turned on from \(from)."), "\(says)")
        }
    }

    @Test func whatToConfirmFirstIsReadOnlyWhereItIsSaid() throws {
        for (rest, says) in [("}", nil), (#","confirm_first":"Confirm Pocket on Desk first"}"#, "Confirm Pocket on Desk first")] {
            let line = #"{"trust":"ask","rules":[],"tools":[],"never_ask":false"# + rest
            #expect(try JSONDecoder().decode(ComputerUse.self, from: Data(line.utf8)).confirmFirst == says)
        }
    }

    /// A reply that was lost on the way is no failure if the machine kept what was chosen.
    @Test func aLostReplyIsReadOnceMore() async throws {
        struct Lost: Error {}
        for (kept, on, fails) in [(true, true, false), (false, true, true), (false, false, false)] {
            let ask: (DaemonRequest) async throws -> DaemonResponse = { request in
                if case .neverAskSet = request { throw Lost() }
                let line = #"{"type":"computer_trust","trust":"ask","rules":[],"tools":[],"never_ask":\#(kept)}"#
                return try JSONDecoder().decode(DaemonResponse.self, from: Data(line.utf8))
            }
            let use = try? await NeverAsk.set(on, ask: ask)
            #expect((use == nil) == fails)
            #expect(use?.neverAsk == (fails ? nil : on))
        }
    }

    /// A phone can change it while the page is open. What failed here isn't wiped by that.
    @Test func thePageReadsAgainWhatOthersChange() async throws {
        var trust = "ask"
        var refuses = false
        let state = ComputerUseState { request in
            if case .computerTrustSet = request, refuses { return .error(code: "X", message: "The disk is full.", detail: nil) }
            return try Self.reply(trust)
        }
        let follows = Task { await state.follow(every: .milliseconds(1)) }
        while state.current == nil { await Task.yield() }
        trust = "off"
        while state.current?.trust != .off { await Task.yield() }
        refuses = true
        await state.choose(.full)
        try await Task.sleep(for: .milliseconds(20))
        #expect(state.failure?.isChange == true)
        follows.cancel()
        await follows.value
    }

    /// The form that asked says it, and the page has nothing to try again.
    @Test func aRuleThatIsRefusedLeavesThePageAsItIs() async throws {
        var refuses = true
        let state = ComputerUseState { request in
            if case .computerRuleAdd = request, refuses { return .error(code: "X", message: "No website.", detail: nil) }
            return try Self.reply("full", rules: refuses ? "" : Self.never)
        }
        await state.load()
        let rule = NewComputerRule(answer: .never, what: .delete, place: .anywhere)
        #expect(await state.add(rule) == "No website.")
        #expect(state.failure == nil)
        refuses = false
        #expect(await state.add(rule) == nil)
        #expect(state.current?.rules.count == 1)
    }

    /// Its last time was used meanwhile: nothing failed, and the list is read again.
    @Test func aRuleThatIsGoneIsTakenOffTheList() async throws {
        var rules = Self.never
        let state = ComputerUseState { request in
            if case .computerRuleRemove = request { return .error(code: "RULE_GONE", message: "It is gone.", detail: nil) }
            return try Self.reply("full", rules: rules)
        }
        await state.load()
        let id = try #require(state.current?.rules.first?.id)
        rules = ""
        await state.remove(ruleId: id)
        #expect(state.failure == nil)
        #expect(state.current?.rules.isEmpty == true)
    }

    @Test func aRolesLevelIsSentAsItWasSeen() throws {
        let trust = { (level: ComputerTrust?) in
            try json(.roleTrustSet(projectRoot: "/code/shop", name: "mail", digest: "d1", trust: level))
        }
        var sent = ["type": "role_trust_set", "project_root": "/code/shop", "name": "mail", "digest": "d1"]
        #expect(try trust(nil) == sent)
        sent["trust"] = "off"
        #expect(try trust(.off) == sent)
    }

    @Test func aRuleReadsAsTheDaemonSendsIt() throws {
        guard case .computerTrust(let use) = try Self.reply("full", rules: "\(Self.always),\(Self.never)") else {
            Issue.record("Expected the computer's trust")
            return
        }
        #expect(use.trust == .full)
        #expect(use.rules.map(\.says) == ["Allow", "Never"])
        #expect(use.rules.map(\.title) == ["Send in “Mail”", "Delete anywhere"])
        #expect(use.rules[0].until == Date(timeIntervalSince1970: 1_798_740_000))
        #expect(use.rules[0].counts.hasSuffix(" · once more"))
        #expect(use.rules[1].counts == "Every agent")
    }

    @Test func aFailedChangeKeepsTheLevelThatCountsAndCanBeTriedAgain() async throws {
        var sent: [DaemonRequest] = []
        var fails = false
        let state = ComputerUseState { request in
            sent.append(request)
            if fails { return .error(code: "PERSON_ONLY", message: "Only you can.", detail: nil) }
            if case .computerTrustSet(let trust) = request { return try Self.reply(trust.rawValue) }
            return try Self.reply("ask", rules: Self.never)
        }
        #expect(state.current == nil)
        await state.load()
        #expect(state.current?.trust == .ask)

        fails = true
        await state.choose(.off)
        #expect(state.current?.trust == .ask)
        #expect(state.failure == .init(step: .choose(.off), message: "Only you can."))
        #expect(!state.isChanging)

        fails = false
        await state.retry()
        #expect(state.current?.trust == .off)
        #expect(state.failure == nil)
        #expect(sent.count == 3)
    }

    @Test func aThirdhandThatCantBeHeldIsAskedOnlyWhereThatEndsNothing() async throws {
        func tool(_ held: String) -> String { #"{"name":"hand"\#(held)}"# }
        for (trust, before, after, asks) in [
            ("off", "", #","held":true"#, true), ("off", #","held":false"#, #","held":false"#, true),
            ("ask", "", #","held":false"#, true), ("full", #","held":false"#, "", false),
            ("ask", #","held":true"#, "", false),
        ] {
            var tried: [String] = []
            let state = ComputerUseState { request in
                if case .ownToolTry(let name) = request {
                    tried.append(name)
                    return .error(code: "X", message: "Its answer isn't read.", detail: nil)
                }
                return try Self.reply(trust, tools: tool(tried.isEmpty ? before : after))
            }
            await state.load()
            #expect(tried == (asks ? ["hand"] : []), "\(trust) \(before)")
            #expect(!state.isAsking)
            let held = (asks ? after : before).contains("true")
            #expect((state.current?.unheld == nil) == held, "\(trust) \(before)")
        }
    }

    /// One from before there were levels: the page promises nothing, and has two choices.
    @Test func aThirdhandThatNamesNoLevelIsOffOrAsItIs() throws {
        let reply = try Self.reply("ask", tools: #"{"name":"hand","held":false}"#)
        guard case .computerTrust(let use) = reply else {
            Issue.record("Expected the computer's trust")
            return
        }
        let tool = try #require(use.unheld)
        #expect(ComputerUse.notice(of: tool).title == "This thirdhand can’t be held to a level yet")
        #expect(UnheldChoice.allCases.map(\.title) == ["Off", "On, as it is now"])
        #expect(UnheldChoice.allCases.map(\.trust) == [.off, .ask])
        #expect(UnheldChoice.asItIs.sentence(on: "this Mac").contains("up to thirdhand, not to PurePoint"))
    }

    /// What the page says, word for word as on Windows (`docs/reference/fixtures/computer-use.json`).
    private struct Words: Decodable {
        struct Level: Decodable { let trust, title, sentence: String }
        struct Notice: Decodable { let title, text: String }
        struct Never: Decodable { let title, chip, confirm, means, details: String }
        let levels: [Level]
        let asItIs: Level
        let notHeld, notAsked: Notice
        let neverAsk: Never
    }

    @Test func thePageSaysWhatWindowsSays() throws {
        let repository = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        let data = try Data(contentsOf: repository.appendingPathComponent("docs/reference/fixtures/computer-use.json"))
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let words = try decoder.decode(Words.self, from: data)
        let on = { (text: String) in text.replacingOccurrences(of: "<computer>", with: "this Mac") }
        for (trust, level) in zip(ComputerTrust.allCases, words.levels) {
            #expect([trust.rawValue, trust.title, trust.sentence(on: "this Mac")] == [level.trust, level.title, on(level.sentence)])
        }
        #expect(words.levels.count == ComputerTrust.allCases.count)
        let asItIs = UnheldChoice.asItIs
        #expect(asItIs.title == words.asItIs.title)
        #expect(asItIs.sentence(on: "this Mac") == words.asItIs.sentence)
        for (held, notice) in [(#","held":false"#, words.notHeld), ("", words.notAsked)] {
            let reply = try Self.reply("ask", tools: #"{"name":"hand"\#(held)}"#)
            guard case .computerTrust(let use) = reply else { throw CocoaError(.coderReadCorrupt) }
            let says = ComputerUse.notice(of: try #require(use.unheld))
            #expect([says.title, says.text] == [notice.title, notice.text])
        }
        let never = words.neverAsk
        #expect([NeverAsk.title, NeverAsk.chip, NeverAsk.confirm, NeverAsk.means] == [never.title, never.chip, never.confirm, never.means])
        #expect(NeverAsk.details(on: "this Mac") == on(never.details))
    }

    @Test func aReadThatAChangeOvertookDoesNotShow() async throws {
        var release: CheckedContinuation<Void, Never>?
        let state = ComputerUseState { request in
            if case .computerTrustSet(let trust) = request { return try Self.reply(trust.rawValue) }
            await withCheckedContinuation { release = $0 }
            return try Self.reply("full")
        }
        let load = Task { await state.load() }
        while release == nil { await Task.yield() }
        await state.choose(.off)
        release?.resume()
        await load.value
        #expect(state.current?.trust == .off)
    }
}
