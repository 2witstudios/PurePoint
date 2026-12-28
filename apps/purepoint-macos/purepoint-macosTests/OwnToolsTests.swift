import Foundation
import Testing
@testable import PurePoint

/// The person's own tools: what the page says of one, and what is typed to change it.
struct OwnToolsTests {
    private let here = ToolPlace(machineId: nil, name: "Mac")
    private let away = ToolPlace(machineId: UUID(), name: "Desk", isHub: true)

    private func info(_ state: OwnToolInfo.State, missing: [String] = [], problem: String? = nil) -> OwnToolInfo {
        var info = OwnToolInfo(OwnTool(name: "linear", kind: .web, what: "https://mcp.linear.app/mcp"), state: state)
        (info.missing, info.problem) = (missing, problem)
        return info
    }

    // MARK: - The daemon's words

    @Test func whatTheDaemonSaysShouldBeReadWithWhatItLeavesOut() throws {
        let line = """
            {"type":"own_tools","revision":"r1","tools":[
              {"tool":{"name":"desk","runs":{"kind":"server","command":"npx","args":["-y","x"],"env":["KEY"]},
                "time_limit":60,"per_chat":true},"added_by":{"agent_id":"ag-1","name":"Ada"},"added_at":10,
                "state":"needs_sign_in","offers":[{"name":"look"}],"sign_in":{"state":"expired"}},
              {"tool":{"name":"web","runs":{"kind":"web","url":"https://a.example"}},"added_at":10,"state":"ready"}]}
            """
        guard case .ownTools(let revision, let tools) = try JSONDecoder().decode(DaemonResponse.self, from: Data(line.utf8))
        else { return #expect(Bool(false), "another answer") }
        #expect(revision == "r1")
        let desk = try #require(tools.first)
        #expect(desk.tool.runs == .server(command: "npx", args: ["-y", "x"], env: ["KEY"], folder: nil))
        #expect(desk.tool.perChat && !desk.tool.bound && !desk.tool.off)
        #expect(desk.addedBy?.name == "Ada")
        #expect(desk.offers == [.init(name: "look")])
        #expect(desk.signIn?.state == .expired)
        #expect(tools.last?.tool.runs == .web(url: "https://a.example", headers: []))
        #expect(tools.last?.offers == nil)
    }

    @Test func aToolShouldBeSentAsItWasRead() throws {
        for runs in [
            OwnTool.Runs.web(url: "https://a.example", headers: ["Authorization"]),
            .server(command: "npx", args: ["a b"], env: ["KEY"], folder: "/tmp"),
            .program(command: "ffmpeg", args: [], env: []),
        ] {
            var tool = OwnTool(name: "t", runs: runs)
            (tool.guide, tool.timeLimit, tool.bound) = ("Use it.", 60, true)
            #expect(try JSONDecoder().decode(OwnTool.self, from: JSONEncoder().encode(tool)) == tool)
        }
    }

    // MARK: - Words

    @Test func aRowShouldSayWhatItsToolWaitsFor() {
        let says = { (info: OwnToolInfo) in
            let tool = ListedTool(place: here, info: info)
            return "\(tool.note)|\(tool.needsPerson)"
        }
        #expect(says(info(.running)) == "|false")
        #expect(says(info(.off)) == "Off|false")
        #expect(says(info(.needsSignIn)) == "Sign in|true")
        #expect(says(info(.failed)) == "Not working|true")
        #expect(says(info(.failed, missing: ["KEY"])) == "Needs a value|true")
    }

    @Test func aToolThatCantBeUsedShouldSayTheOneThingToDo() {
        let trouble = { ListedTool(place: here, info: $0).trouble }
        #expect(trouble(info(.ready)) == nil)
        #expect(trouble(info(.needsSignIn))?.fix == .signIn)
        #expect(trouble(info(.failed, missing: ["A", "B"]))?.text.contains("A and B") == true)
        #expect(trouble(info(.failed, problem: "It ended.")) == .init(text: "It ended.", fix: .retry))
        var again = info(.failed, problem: "KEY has to be typed again.")
        again.typeAgain = ["KEY"]
        #expect(trouble(again) == .init(text: "KEY has to be typed again.", fix: .value))
        #expect(trouble(info(.failed, missing: ["KEY"], problem: "It can’t."))?.text == "It can’t.")
        var ended = info(.needsSignIn)
        ended.signIn = .init(state: .expired)
        #expect(trouble(ended)?.text.contains("has ended") == true)
    }

    @Test func aFieldShouldNotCallAValueSavedThatHasToBeTypedAgain() {
        let tool = OwnTool(name: "t", runs: .program(command: "mail", args: [], env: ["KEY"]))
        var info = OwnToolInfo(tool, state: .ready)
        let hint = { (info: OwnToolInfo) in ToolDraft(tool, on: nil).hint("KEY", in: info) }
        #expect(hint(info).text == "Saved")
        #expect(hint(info).help == "Saved. Type to replace it")
        info.missing = ["KEY"]
        #expect(hint(info).text == "Needs a value")
        (info.missing, info.typeAgain) = ([], ["KEY"])
        #expect(hint(info).text == "Type it again")
    }

    @Test func aToolOnTheWebShouldGoToTheHubAndAnyOtherHere() {
        #expect(ToolPlace.suggested(for: .web, among: [here, away]) == away)
        #expect(ToolPlace.suggested(for: .server, among: [here, away]) == here)
        var gone = away
        gone.isReachable = false
        #expect(ToolPlace.suggested(for: .web, among: [here, gone]) == here)
        #expect(ToolPlace.suggested(for: .web, among: [gone]) == nil)
    }

    // MARK: - Changing one

    @Test func aDraftThatIsNotChangedShouldBeTheToolItCameFrom() {
        var tool = OwnTool(name: "t", runs: .program(command: "sh", args: ["-c", "a\nb"], env: ["A"]))
        (tool.guide, tool.timeLimit) = ("Use it.", 60)
        #expect(ToolDraft(tool, on: nil).edited == tool, "also an argument with a line break of its own")
        var draft = ToolDraft(tool, on: nil)
        draft.args = "-c\nc"
        #expect(draft.edited.runs == .program(command: "sh", args: ["-c", "c"], env: ["A"]))
    }

    @Test func aSecretShouldKeepWhatWasTypedWhenItIsRenamedAndGoWithItsName() {
        var draft = ToolDraft(OwnTool(name: "t", kind: .web, what: "https://a.example/${TEAM}"), on: nil)
        #expect(draft.referencedSecrets == ["TEAM"])
        draft.addName()
        draft.named[0].value = "key"
        draft.values = ["TEAM": "blue"]
        // On its way to its own name, the second has the name of the first.
        draft.addName()
        draft.named[1].value = "other"
        for name in ["Authorization", "Authorization-2"] {
            draft.named[0].name = "Authorization"
            draft.named[1].name = name
        }
        #expect(draft.secrets == ["Authorization": "key", "Authorization-2": "other", "TEAM": "blue"])
        draft.named.removeLast()
        #expect(draft.secrets == ["Authorization": "key", "TEAM": "blue"])
        #expect(draft.edited.runs == .web(url: "https://a.example/${TEAM}", headers: ["Authorization"]))
        draft.named = []
        draft.url = "https://a.example"
        #expect(draft.secrets.isEmpty)
    }

    @Test func aCommandShouldTakeThePlaceOfWhatWasTypedForItAlone() {
        var draft = ToolDraft(OwnTool(name: "t", kind: .web, what: "https://a.example/${TEAM}/${ROOM}"), on: nil)
        let saved = draft
        draft.addName()
        draft.named[0].name = " Authorization "
        draft.named[0].value = "typed"
        draft.values = ["TEAM": "red", "ROOM": "1"]
        var then = draft
        draft.named[0].value = "since"
        draft.values["TEAM"] = "blue"
        let since = draft
        draft.forgetTyped("Authorization", in: then)
        draft.forgetTyped("TEAM", in: then)
        #expect(draft == since, "what was typed after the command was sent stays")
        then = draft
        draft.forgetTyped("Authorization", in: then)
        draft.forgetTyped("TEAM", in: then)
        #expect(draft.secrets == ["ROOM": "1"])
        draft.named = []
        draft.forgetTyped("ROOM", in: then)
        #expect(draft == saved, "nothing is left to save")
    }

    @Test func aCommandShouldFetchOnlyASavedSecretHereAndNoneInAnAddress() throws {
        let info = { (runs: OwnTool.Runs) in OwnToolInfo(OwnTool(name: "t", runs: runs), state: .ready) }
        let mail = info(.program(command: "mail", args: ["--as=${WHO}"], env: ["KEY"]))
        var draft = ToolDraft(mail.tool, on: nil)
        #expect(draft.canFetch("KEY", in: mail) && draft.canFetch("WHO", in: mail) && !draft.canFetch("X", in: mail))
        #expect(!ToolDraft(mail.tool, on: UUID()).canFetch("KEY", in: mail), "it is said on its own computer")
        draft.command = "other"
        #expect(!draft.canFetch("KEY", in: mail), "the person has not saved what it runs")
        let web = info(.web(url: "https://a.example/${TEAM}", headers: ["Authorization"]))
        #expect(ToolDraft(web.tool, on: nil).canFetch("Authorization", in: web))
        #expect(!ToolDraft(web.tool, on: nil).canFetch("TEAM", in: web))
        let both = info(.web(url: "https://a.example/${Authorization}", headers: ["Authorization"]))
        #expect(!ToolDraft(both.tool, on: nil).canFetch("Authorization", in: both), "it is in the address too")
        let from = OwnToolInfo.FetchedFrom.command(["pass", "a b"])
        #expect(try JSONDecoder().decode(OwnToolInfo.FetchedFrom.self, from: JSONEncoder().encode(from)) == from)
    }

    @Test func whatTheySayYesToShouldHaveNothingUnseen() {
        let runs = OwnTool.Runs.server(command: "mail", args: ["a\u{202e}b", "é\n"], env: [], folder: "/x\u{200b}")
        #expect(runs.line == #"mail a\u{202e}b "é\u{a}", in /x\u{200b}"#)
        #expect(OwnTool.Runs.web(url: "https://a.example/\u{2066}", headers: []).line == #"https://a.example/\u{2066}"#)
    }

    // MARK: - A new one

    @Test func aCommandLineShouldBeSplitAsAShellWould() {
        #expect(OwnTool.split(#"npx -y "a b" 'c "d"' "#) == ["npx", "-y", "a b", #"c "d""#])
        #expect(OwnTool.split(#"C:\tools\x.exe """#) == [#"C:\tools\x.exe"#, ""])
        #expect(OwnTool.split("  ").isEmpty)
    }

    @Test func aLineShouldBeReadBackAsTheSameWords() {
        for parts in [
            ["pass", "show", "mail/key"], [#"C:\Program Files\pass.exe"#, ""], ["say", #"it's "so""#, "\"", "'"],
            ["pass", "\u{301} x", "\"\u{301}", "a\r\nb"],
        ] {
            #expect(OwnTool.split(OwnTool.line(parts)) == parts)
        }
    }

    @Test(arguments: [
        (ToolKind.web, "https://mcp.linear.app/mcp", "linear"), (.web, "https://example.com", "example"),
        (.web, "linear", ""), (.server, "npx -y @modelcontextprotocol/server-memory", "memory"),
        (.server, "uvx mcp-server-git@1.2", "git"), (.server, "/opt/my tool", "my"),
        (.program, "ffmpeg -hide_banner", "ffmpeg"),
    ])
    func aNameShouldBeSuggestedByWhatItRuns(kind: ToolKind, what: String, name: String) {
        #expect(OwnTool.suggestedName(kind, what) == name)
    }
}
