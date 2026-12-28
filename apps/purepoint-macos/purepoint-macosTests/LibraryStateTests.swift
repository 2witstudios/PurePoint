import Foundation
import Testing
@testable import PurePoint

/// The Agents & skills page's items and unsaved edits, saved to a daemon in memory.
@MainActor
struct LibraryStateTests {
    private let daemon = LibraryDaemon()
    private let roots = ["/p/app"]

    private func library() -> LibraryState {
        let (definitions, triggers) = (
            DefinitionsState(client: daemon.client), TriggerSettingsState(client: daemon.client)
        )
        return LibraryState(
            definitions: definitions, triggers: triggers, skills: SkillsState(client: daemon.client),
            tools: ToolsState())
    }

    private func until(_ what: Comment, _ done: () -> Bool) async throws {
        for _ in 0..<400 where !done() { try await Task.sleep(for: .milliseconds(5)) }
        #expect(done(), what)
    }

    /// Selects an item and waits for its text, which the editor reads off the main thread.
    private func open(_ id: LibraryItemID, in library: LibraryState) async throws -> DefinitionSession {
        library.select(id)
        let draft = try #require(library.drafts[id])
        if let editor = draft.editor { try await until("its text opens") { editor.currentFile != nil } }
        return draft
    }

    private let tidy = LibraryItemID.prompt("/p/app:tidy")

    // MARK: - Saving

    @Test func givenEditedTextAndAFieldShouldSaveThemAsOne() async throws {
        daemon.prompt("tidy", root: "/p/app", body: "Tidy it.", agent: "codex")
        let library = library()
        await library.load(projectRoots: roots)
        let draft = try await open(tidy, in: library)
        #expect(draft.editor?.currentFile?.name == "tidy.md")
        #expect(!library.hasUnsavedEdits(tidy))

        draft.editor?.updateContent(content: "Tidy {{FILE}}.")
        guard case .prompt(var prompt) = draft.item else { return }
        prompt.description = "Clean up"
        draft.item = .prompt(prompt)
        #expect(library.hasUnsavedEdits(tidy))
        #expect(draft.variables == ["FILE"])

        await draft.save()
        #expect(draft.error == nil)
        #expect(!draft.isDirty)
        #expect(daemon.requests("save_template").count == 1)
        let saved = daemon.fields("template", "tidy", root: "/p/app")
        #expect(saved?["body"] as? String == "Tidy {{FILE}}.")
        #expect(saved?["description"] as? String == "Clean up")
        #expect(saved?["agent"] as? String == "codex")
    }

    @Test func givenAnAgentShouldSendBackWhatThePageDoesNotShow() async throws {
        daemon.agent("reviewer", root: nil, ["icon": "shield", "inline_prompt": "Review it.", "role": "reviewer"])
        let library = library()
        await library.load(projectRoots: roots)
        let draft = try await open(.agent("global:reviewer"), in: library)
        guard case .agent(var def) = draft.item else { return }
        def.tags = ["review"]
        draft.item = .agent(def)
        await draft.save()
        let sent = daemon.requests("save_agent_def").last
        #expect(sent?["icon"] as? String == "shield")
        #expect(sent?["role"] as? String == "reviewer")
        #expect(sent?["inline_prompt"] as? String == "Review it.")
        #expect(sent?["tags"] as? [String] == ["review"])
        #expect(sent?["scope"] as? String == "global")
    }

    @Test func givenARefusedSaveShouldKeepTheEditsAndSayWhy() async throws {
        daemon.prompt("tidy", root: "/p/app", body: "Tidy it.")
        let library = library()
        await library.load(projectRoots: roots)
        let draft = try await open(tidy, in: library)
        draft.editor?.updateContent(content: "Mine")
        daemon.refuse("save_template", "the disk is full")
        await draft.save()
        #expect(draft.error == "Could not save tidy: the disk is full")
        #expect(draft.isDirty && draft.editor?.currentFile?.content == "Mine")
    }

    // MARK: - A change made elsewhere

    @Test func givenAnItemChangedSinceItWasOpenedASaveShouldConflictAndOverwriteOnlyWhenAsked() async throws {
        daemon.prompt("tidy", root: "/p/app", body: "Tidy it.")
        let library = library()
        await library.load(projectRoots: roots)
        let draft = try await open(tidy, in: library)
        draft.editor?.updateContent(content: "Mine")
        daemon.prompt("tidy", root: "/p/app", body: "Theirs")

        await draft.save()
        #expect(draft.editor?.saveConflict == true)
        #expect(daemon.requests("save_template").isEmpty, "nothing is written")
        #expect(draft.isDirty)

        await draft.save(overwriting: true)
        #expect(draft.editor?.saveConflict == false)
        #expect(!draft.isDirty)
        #expect(daemon.fields("template", "tidy", root: "/p/app")?["body"] as? String == "Mine")
    }

    @Test func givenAConflictReloadShouldShowWhatIsSaved() async throws {
        daemon.prompt("tidy", root: "/p/app", body: "Tidy it.")
        let library = library()
        await library.load(projectRoots: roots)
        let draft = try await open(tidy, in: library)
        draft.editor?.updateContent(content: "Mine")
        daemon.prompt("tidy", root: "/p/app", body: "Theirs", description: "Newer")
        await draft.save()
        draft.editor?.reloadFile()
        try await until("the saved text shows") { draft.editor?.currentFile?.content == "Theirs" }
        #expect(!draft.isDirty)
        #expect(draft.item == draft.saved)
        guard case .prompt(let prompt) = draft.saved else { return }
        #expect(prompt.description == "Newer")
    }

    @Test func givenASwarmChangedSinceShouldConflictOnItsFields() async throws {
        daemon.swarm("team", root: "/p/app")
        let library = library()
        await library.load(projectRoots: roots)
        let draft = try await open(.swarm("/p/app:team"), in: library)
        #expect(draft.editor == nil, "a swarm has no text")
        guard case .swarm(var def) = draft.item else { return }
        def.worktreeCount = 5
        draft.item = .swarm(def)
        daemon.swarm("team", root: "/p/app", roster: [["agent_def": "a", "role": "", "quantity": 1]])
        await draft.save()
        #expect(draft.hasConflict)
        #expect(daemon.requests("save_swarm_def").isEmpty)
        await draft.reload()
        #expect(!draft.hasConflict && !draft.isDirty)
        guard case .swarm(let now) = draft.item else { return }
        #expect(now.roster.map(\.agentDef) == ["a"])
    }

    // MARK: - Unsaved edits

    @Test func givenUnsavedEditsShouldKeepThemThroughAnotherItemAndAReload() async throws {
        daemon.prompt("tidy", root: "/p/app", body: "Tidy it.")
        daemon.prompt("other", root: nil, body: "Other")
        let library = library()
        await library.load(projectRoots: roots)
        let draft = try await open(tidy, in: library)
        draft.editor?.updateContent(content: "Mine")
        _ = try await open(.prompt("global:other"), in: library)
        await library.load(projectRoots: roots)
        #expect(library.hasUnsavedEdits(tidy))
        library.select(tidy)
        #expect(library.drafts[tidy] === draft)
        #expect(draft.editor?.currentFile?.content == "Mine")
        #expect(library.drafts.count == 1, "one without edits isn't kept")
    }

    @Test func givenNoEditsAReloadShouldShowWhatChangedElsewhere() async throws {
        daemon.prompt("tidy", root: "/p/app", body: "Tidy it.")
        let library = library()
        await library.load(projectRoots: roots)
        let draft = try await open(tidy, in: library)
        daemon.prompt("tidy", root: "/p/app", body: "Theirs")
        await library.load(projectRoots: roots)
        #expect(draft.editor?.currentFile?.content == "Theirs")
        #expect(!draft.isDirty)
    }

    @Test func givenADeletedItemShouldDropItsEditsAndSelectAnother() async throws {
        daemon.prompt("tidy", root: "/p/app", body: "Tidy it.")
        daemon.prompt("other", root: nil, body: "Other")
        let library = library()
        await library.load(projectRoots: roots)
        try await open(tidy, in: library).editor?.updateContent(content: "Mine")
        try await library.delete(tidy, projectRoots: roots)
        #expect(library.drafts[tidy] == nil)
        #expect(library.selection == .prompt("global:other"))
        #expect(daemon.fields("template", "tidy", root: "/p/app") == nil)
    }

    @Test func givenAProjectThatCannotBeReadShouldKeepItsItemsAndTheirEdits() async throws {
        daemon.prompt("tidy", root: "/p/app", body: "Tidy it.")
        let library = library()
        await library.load(projectRoots: roots)
        try await open(tidy, in: library).editor?.updateContent(content: "Mine")
        daemon.refuse("list_templates", "not now")
        await library.load(projectRoots: roots)
        #expect(library.section(.prompts).error == "Could not load prompts: not now")
        #expect(library.section(.agents).error == nil, "each section fails on its own")
        #expect(library.hasUnsavedEdits(tidy))
    }

    @Test func givenAListThatFailsShouldNameItInItsSection() async {
        for type in ["list_agent_defs", "list_swarm_defs", "list_trigger_presets"] { daemon.refuse(type, "not now") }
        let library = library()
        await library.load(projectRoots: roots)
        #expect(library.section(.agents).error == "Could not load agents: not now")
        #expect(library.section(.swarms).error == "Could not load swarms: not now")
        #expect(library.section(.presets).error == "Could not load trigger presets: not now")
    }

    @Test func givenAMachineTooOldForAListShouldSayToUpdateIt() async {
        let unknown = "unknown variant `list`, expected one of `health`, `status`"
        let lists = ["list_templates", "list_agent_defs", "list_swarm_defs", "list_trigger_presets"]
        for type in lists { daemon.refuse(type, code: "PARSE_ERROR", unknown) }
        let library = library()
        await library.load(projectRoots: roots)
        let sentence = "That machine needs a newer PurePoint to work with this machine."
        #expect(library.section(.prompts).error == "Could not load prompts: \(sentence)")
        #expect(library.section(.agents).error == "Could not load agents: \(sentence)")
        #expect(library.section(.swarms).error == "Could not load swarms: \(sentence)")
        #expect(library.section(.presets).error == "Could not load trigger presets: \(sentence)")
    }

    /// Its project closed, or someone else deleted it.
    @Test func givenUnsavedEditsShouldKeepAnItemThatLeavesTheListUntilTheyAreSaved() async throws {
        daemon.prompt("tidy", root: "/p/app", body: "Tidy it.")
        daemon.prompt("other", root: "/p/app", body: "Other")
        let library = library()
        await library.load(projectRoots: roots)
        let draft = try await open(tidy, in: library)
        draft.editor?.updateContent(content: "Mine")
        daemon.put("template", "tidy", root: "/p/app", nil)
        daemon.put("template", "other", root: "/p/app", nil)
        await library.load(projectRoots: roots)
        #expect(library.section(.prompts).rows.map(\.title) == ["tidy"], "only the one with edits stays")
        #expect(library.selection == tidy && library.hasUnsavedEdits(tidy))
        #expect(library.drafts[tidy] === draft && draft.editor?.currentFile?.content == "Mine")

        await draft.save()
        #expect(draft.editor?.saveConflict == true, "it is gone, so a save asks first")
        #expect(daemon.fields("template", "tidy", root: "/p/app") == nil)
        await draft.save(overwriting: true)
        await library.load(projectRoots: roots)
        #expect(daemon.fields("template", "tidy", root: "/p/app")?["body"] as? String == "Mine")
        #expect(library.section(.prompts).rows.map(\.title) == ["tidy"] && !library.hasUnsavedEdits(tidy))
    }

    /// The iPad's machine drops out of the mesh, or a project closes and opens again.
    @Test func givenProjectsThatGoAwayForAMomentShouldKeepTheEditsThroughout() async throws {
        daemon.prompt("tidy", root: "/p/app", body: "Tidy it.")
        daemon.swarm("team", root: "/p/app")
        let team = LibraryItemID.swarm("/p/app:team")
        let library = library()
        await library.load(projectRoots: roots)
        let swarm = try await open(team, in: library)
        guard case .swarm(var def) = swarm.item else { return }
        def.worktreeCount = 5
        swarm.item = .swarm(def)
        let prompt = try await open(tidy, in: library)
        prompt.editor?.updateContent(content: "Mine")

        await library.load(projectRoots: [])
        #expect(library.selection == tidy && library.hasUnsavedEdits(tidy) && library.hasUnsavedEdits(team))
        await library.load(projectRoots: roots)
        #expect(library.selection == tidy && library.drafts[tidy] === prompt && library.drafts[team] === swarm)
        #expect(library.section(.prompts).rows.count == 1 && library.section(.swarms).rows.count == 1, "listed once")

        await prompt.save()
        await swarm.save()
        #expect(daemon.fields("template", "tidy", root: "/p/app")?["body"] as? String == "Mine")
        #expect(daemon.fields("swarm_def", "team", root: "/p/app")?["worktree_count"] as? Int == 5)
    }

    /// One saved by its fields says so itself; for a prompt's text the editor does.
    @Test func givenAGoneSwarmWithUnsavedEditsASaveShouldAskAndOverwriteShouldWriteItBack() async throws {
        daemon.swarm("team", root: "/p/app")
        let library = library()
        await library.load(projectRoots: roots)
        let draft = try await open(.swarm("/p/app:team"), in: library)
        guard case .swarm(var def) = draft.item else { return }
        def.worktreeCount = 5
        draft.item = .swarm(def)
        daemon.put("swarm_def", "team", root: "/p/app", nil)
        await library.load(projectRoots: roots)
        await draft.save()
        #expect(draft.hasConflict && daemon.fields("swarm_def", "team", root: "/p/app") == nil)
        await draft.save(overwriting: true)
        #expect(!draft.hasConflict && !draft.isDirty)
        #expect(daemon.fields("swarm_def", "team", root: "/p/app")?["worktree_count"] as? Int == 5)
    }

    @Test func givenAGoneItemWithUnsavedEditsDeleteShouldDropThem() async throws {
        daemon.swarm("team", root: "/p/app")
        let id = LibraryItemID.swarm("/p/app:team")
        let library = library()
        await library.load(projectRoots: roots)
        let draft = try await open(id, in: library)
        guard case .swarm(var def) = draft.item else { return }
        def.worktreeCount = 5
        draft.item = .swarm(def)
        await library.load(projectRoots: [])
        #expect(library.section(.swarms).rows.map(\.id) == [id], "its project closed")
        try await library.delete(id, projectRoots: [])
        #expect(library.section(.swarms).rows.isEmpty && library.drafts[id] == nil)
        #expect(daemon.requests("delete_swarm_def").isEmpty, "the list no longer has it to delete")
    }

    // MARK: - Rows being typed in

    /// SwiftUI drops the focus of a field whose row gets another identity.
    @Test func givenASwarmChangedElsewhereShouldKeepItsRows() async throws {
        let entry = { (agent: String, role: String) -> [String: Any] in
            ["agent_def": agent, "role": role, "quantity": 1]
        }
        daemon.swarm("team", root: "/p/app", roster: [entry("a", ""), entry("b", "")])
        let library = library()
        await library.load(projectRoots: roots)
        let draft = try await open(.swarm("/p/app:team"), in: library)
        guard case .swarm(let before) = draft.item else { return }
        daemon.swarm("team", root: "/p/app", roster: [entry("a", ""), entry("b", "tests"), entry("c", "")])
        await library.load(projectRoots: roots)
        guard case .swarm(let after) = draft.item else { return }
        #expect(after.roster.map(\.role) == ["", "tests", ""])
        #expect(after.roster.prefix(2).map(\.id) == before.roster.map(\.id))
        #expect(Set(after.roster.map(\.id)).count == 3)
    }

    @Test func givenASavedPresetShouldKeepItsRowsAndHaveNothingUnsaved() async throws {
        let library = library()
        await library.load(projectRoots: roots)
        let item = try #require(LibraryState.new(.presets, name: "ship", reach: .init(root: "/p/app")))
        try await library.create(item, projectRoots: roots)
        let draft = try await open(item.id, in: library)
        let rows = try #require(draft.preset?.items.map(\.id))
        draft.preset?.description = " Tidy up "
        #expect(draft.isDirty)
        await draft.save()
        #expect(draft.error == nil)
        #expect(!draft.isDirty, "a save trims what was typed")
        #expect(draft.preset?.description == "Tidy up")
        #expect(draft.preset?.items.map(\.id) == rows)
    }

    // MARK: - An agent's prompt

    @Test func givenASavedPromptShouldShowItReadOnlyInPlaceOfTheAgentsOwn() async throws {
        daemon.prompt("tidy", root: "/p/app", body: "The project's")
        daemon.prompt("tidy", root: nil, body: "Every project's")
        daemon.agent("cleaner", root: "/p/app", ["template": "tidy", "inline_prompt": "Old text"])
        let library = library()
        await library.load(projectRoots: roots)
        let draft = try await open(.agent("/p/app:cleaner"), in: library)
        #expect(!draft.editsText)
        draft.showSavedPrompt()
        let editor = try #require(draft.savedPromptEditor)
        try await until("the saved prompt opens") { editor.currentFile != nil }
        #expect(editor.currentFile?.content == "The project's")
        #expect(editor.currentFile?.isReadOnly == true)
        guard case .agent(var def) = draft.item else { return }
        #expect(library.prompts(for: def).map(\.id) == ["/p/app:tidy"], "a project's hides one of every project")

        // Back to its own text, which was kept all along.
        def.template = nil
        draft.item = .agent(def)
        #expect(draft.editsText)
        #expect(draft.editor?.currentFile?.content == "Old text")
        await draft.save()
        let sent = daemon.requests("save_agent_def").last
        #expect(sent?["template"] == nil)
        #expect(sent?["inline_prompt"] as? String == "Old text")
    }

    // MARK: - New, duplicate, reveal

    @Test func givenANewItemOfEachKindShouldSaveItAndOpenIt() async throws {
        let library = library()
        await library.load(projectRoots: roots)
        for (kind, id) in [
            (LibraryKind.prompts, LibraryItemID.prompt("/p/app:one")), (.agents, .agent("/p/app:one")),
            (.swarms, .swarm("/p/app:one")), (.presets, .preset("/p/app:one")),
        ] {
            let item = try #require(LibraryState.new(kind, name: "one", reach: .init(root: "/p/app")))
            try await library.create(item, projectRoots: roots)
            #expect(library.selection?.kind == kind)
            #expect(library.selection == item.id, "\(id)")
            #expect(library.isTaken("one", kind: kind, reach: .init(root: "/p/app")))
            #expect(library.isTaken("one", kind: kind, reach: .init(root: "/p/app", isGlobal: true)))
            #expect(!library.isTaken("one", kind: kind, reach: .init(root: "/p/other")))
        }
        #expect((daemon.requests("save_trigger_preset").last?["triggers"] as? [Any])?.count == 1)
    }

    @Test func givenNoProjectShouldListMakeAndDeleteItemsOfEveryProject() async throws {
        daemon.prompt("fix", root: nil, body: "Fix it.")
        let library = library()
        await library.load(projectRoots: [])
        #expect(library.section(.prompts).rows.count == 1)
        let everyone = LibraryState.Reach(root: DefinitionsState.noProject, isGlobal: true)
        for kind in [LibraryKind.prompts, .agents, .swarms, .presets] {
            let item = try #require(LibraryState.new(kind, name: "mine", reach: everyone))
            try await library.create(item, projectRoots: [])
            #expect(library.selection == item.id)
            #expect(library.isTaken("mine", kind: kind, reach: everyone))
        }
        let taken = try #require(LibraryState.new(.prompts, name: "Fix", reach: everyone))
        await #expect(throws: (any Error).self) { try await library.create(taken, projectRoots: []) }
        try await library.delete(.prompt("global:fix"), projectRoots: [])
        #expect(daemon.fields("template", "fix", root: nil) == nil)
        #expect(daemon.fields("template", "mine", root: nil) != nil)
    }

    @Test func givenADuplicateShouldCopyWhatIsSavedForWhoeverItIsFor() async throws {
        daemon.agent("reviewer", root: "/p/app", ["icon": "shield", "inline_prompt": "Review it."])
        let library = library()
        await library.load(projectRoots: roots)
        let id = LibraryItemID.agent("/p/app:reviewer")
        try await open(id, in: library).editor?.updateContent(content: "Not saved")
        try await library.duplicate(
            id, name: "reviewer-copy", reach: .init(root: "/p/app", isGlobal: true), projectRoots: roots)
        #expect(library.selection == .agent("global:reviewer-copy"))
        let copy = daemon.fields("agent_def", "reviewer-copy", root: nil)
        #expect(copy?["inline_prompt"] as? String == "Review it.")
        #expect(copy?["icon"] as? String == "shield")
        #expect(library.hasUnsavedEdits(id), "the original keeps its edits")
    }

    /// The daemon saves over an item of the same name, and Review.md and review.md are one file on a Mac.
    @Test func givenANameTakenSinceTheListLoadedShouldNotReplaceThatItem() async throws {
        let library = library()
        await library.load(projectRoots: roots)
        daemon.prompt("review", root: "/p/app", body: "Theirs")
        let item = try #require(LibraryState.new(.prompts, name: "Review", reach: .init(root: "/p/app")))
        await #expect(throws: (any Error).self) { try await library.create(item, projectRoots: roots) }
        #expect(daemon.requests("save_template").isEmpty)
        // One of every project keeps its name free for a project's own.
        daemon.prompt("tidy", root: nil, body: "")
        let own = try #require(LibraryState.new(.prompts, name: "tidy", reach: .init(root: "/p/app")))
        try await library.create(own, projectRoots: roots)
        #expect(library.selection == tidy)
    }

    /// For every kind, whoever the new one is for: another app's item of that name stays as it is.
    @Test(arguments: [LibraryKind.prompts, .agents, .swarms, .presets], [false, true])
    func givenANameThatDiffersOnlyInCaseShouldNotReplaceThatItem(kind: LibraryKind, isGlobal: Bool) async throws {
        let library = library()
        await library.load(projectRoots: roots)
        let reach = LibraryState.Reach(root: "/p/app", isGlobal: isGlobal)
        let saved = try #require(LibraryState.new(kind, name: "review", reach: .init(root: "/p/app")))
        try await self.library().create(saved, projectRoots: roots)
        let saves = { self.daemon.saves }
        #expect(saves() == 1)
        let copy = try #require(LibraryState.new(kind, name: "Review", reach: reach))
        await #expect(throws: (any Error).self, "made since the list loaded") {
            try await library.create(copy, projectRoots: roots)
        }
        await library.load(projectRoots: roots)
        #expect(library.isTaken("REVIEW", kind: kind, reach: reach))
        await #expect(throws: (any Error).self) {
            try await library.duplicate(saved.id, name: "Review", reach: reach, projectRoots: roots)
        }
        #expect(saves() == 1, "nothing was written")
    }

    @Test func givenAnotherProjectThatCannotBeReadShouldStillCreateInThisOne() async throws {
        let both = ["/p/app", "/p/other"]
        daemon.refuse("list_templates", root: "/p/other", "not now")
        let library = library()
        await library.load(projectRoots: both)
        let own = try #require(LibraryState.new(.prompts, name: "tidy", reach: .init(root: "/p/app")))
        try await library.create(own, projectRoots: both)
        #expect(library.selection == tidy)
        // One for every project may share its name with none, so every list has to answer.
        let shared = try #require(LibraryState.new(.prompts, name: "x", reach: .init(root: "/p/app", isGlobal: true)))
        await #expect(throws: (any Error).self) { try await library.create(shared, projectRoots: both) }
    }

    @Test func aDuplicatesNameShouldBeFree() {
        #expect(LibraryState.duplicateName(for: "pu", isTaken: ["pu"].contains) == "pu-copy")
        #expect(LibraryState.duplicateName(for: "pu", isTaken: ["pu-copy", "pu-copy-2"].contains) == "pu-copy-3")
    }

    @Test func givenASectionAskedForBeforeItLoadsShouldOpenItsFirstItem() async throws {
        daemon.prompt("tidy", root: nil, body: "")
        daemon.put("trigger_preset", "on-idle", root: nil, ["description": "", "triggers": [Any]()])
        let library = library()
        library.reveal(.presets)
        await library.load(projectRoots: roots)
        #expect(library.selection?.kind == .presets)
        #expect(library.revealing == .presets, "until the list has scrolled there")
    }

    @Test func givenAnInvalidPresetShouldSaySoInTheList() async {
        daemon.put(
            "trigger_preset", "broken", root: nil, ["description": "", "triggers": [Any](), "error": "bad event"])
        let library = library()
        await library.load(projectRoots: roots)
        let row = library.section(.presets).rows.first
        #expect(row?.isInvalid == true)
        #expect(row?.note == "Global")
    }
}
