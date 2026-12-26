import AppKit
import Foundation
import Testing
@testable import PurePoint

@MainActor
struct CommandPaletteNamingTests {
    private func descendants(_ view: NSView) -> [NSView] {
        [view] + view.subviews.flatMap { descendants($0) }
    }

    private func controls(_ vc: CommandPaletteViewController) throws -> (NSTextField, NSTextView) {
        let views = descendants(vc.view)
        let name = try #require(views.compactMap { $0 as? NSTextField }.first { $0.isEditable && $0.isBezeled })
        let prompt = try #require(views.compactMap { $0 as? NSTextView }.first)
        return (name, prompt)
    }

    private func enterName(_ vc: CommandPaletteViewController, _ field: NSTextField) {
        _ = vc.control(field, textView: NSTextView(), doCommandBy: #selector(NSResponder.insertNewline(_:)))
    }

    /// Every agent, terminal and command goes from the list straight to its prompt.
    @Test func individualLaunchesGoStraightToThePromptAndPreserveDrafts() throws {
        let items: [CommandPaletteItem] = AgentVariant.allVariants.map { .builtIn($0) }
            + [.agentDef(AgentDefinition(name: "custom", command: "my-command"))]
        for item in items {
            let vc = CommandPaletteViewController()
            let (name, prompt) = try controls(vc)
            var results: [CommandPaletteResult] = []
            vc.onSelect = { results.append($0) }
            vc.selectItem(item)
            #expect(name.isHidden)
            #expect(prompt.enclosingScrollView?.isHidden == false)
            prompt.string = "Investigate login"
            vc.handleEscape()
            #expect(prompt.enclosingScrollView?.isHidden == true)
            #expect(results.isEmpty)
            vc.selectItem(item)
            #expect(prompt.string == "Investigate login")
            _ = vc.textView(prompt, doCommandBy: #selector(NSResponder.insertNewline(_:)))
            #expect(results.count == 1)
            switch try #require(results.first) {
            case .spawnBuiltIn(_, let submitted, _), .spawnAgentDef(_, let submitted, _):
                #expect(submitted == "Investigate login")
            default: Issue.record("Expected individual launch")
            }
        }
    }

    /// Enter starts nothing while the Location's computer can't be used, and the palette stays open.
    @Test func aBlockedLocationStartsNothingUntilAnotherIsChosen() throws {
        let place = { (id: String, reason: String?) in
            SpawnLocation(id: id, machineId: nil, name: id, checkoutId: id, unavailableReason: reason)
        }
        let location = SpawnLocationChoice(
            projectId: "p", options: [place("local", nil), place("studio", "studio is offline")], selectedId: "studio")
        let vc = CommandPaletteViewController()
        vc.location = location
        let (name, _) = try controls(vc)
        var results: [CommandPaletteResult] = []
        vc.onSelect = { results.append($0) }
        vc.selectItem(.builtIn(try #require(AgentVariant.variantsWithWorktree.first { $0.kind == .worktree })))
        enterName(vc, name)
        #expect(results.isEmpty)
        #expect(location.selectedId == "studio")
        location.select("local")
        enterName(vc, name)
        #expect(results.count == 1)
    }

    /// ROLE-13: Full unless another is chosen, and nothing starts in a role nobody has approved.
    @Test func anAgentStartsInTheChosenRoleOnceItIsApproved() async throws {
        var approved = false
        let vc = CommandPaletteViewController()
        vc.roles = { _ in
            RoleSource(
                list: {
                    [
                        RoleInfo(name: "full", role: .init(), approved: true, digest: "f", content: ""),
                        RoleInfo(
                            name: "reviewer", role: .init(namesCommands: true), approved: approved, digest: "r",
                            content: "permissions: [read]"),
                    ]
                },
                approve: { _ in
                    approved = true
                    return nil
                })
        }
        let (_, prompt) = try controls(vc)
        var started: [String?] = []
        vc.onSelect = { if case .spawnBuiltIn(_, _, let role) = $0 { started.append(role) } }
        let submit = { _ = vc.textView(prompt, doCommandBy: #selector(NSResponder.insertNewline(_:))) }
        let role = {
            let role = try #require(vc.role)
            while role.roles == nil { await Task.yield() }
            return role
        }

        vc.selectItem(.builtIn(.claude))
        prompt.string = "Look at it"
        try await role().name = "reviewer"
        #expect(vc.awaitsApproval)
        #expect(prompt.enclosingScrollView?.isHidden == true)
        submit()
        #expect(started.isEmpty)

        try await role().approve()
        #expect(prompt.enclosingScrollView?.isHidden == false)
        #expect(prompt.string == "Look at it")
        submit()
        // The choice is kept with the draft, and goes with the item it was made for.
        vc.handleEscape()
        vc.selectItem(.builtIn(.claude))
        submit()
        vc.handleEscape()
        vc.selectItem(.builtIn(.codex))
        submit()
        vc.selectItem(.builtIn(.terminal))
        #expect(vc.role == nil)
        #expect(started == ["reviewer", "reviewer", nil])
    }

    @Test func inlinePromptLaunchesAtOnce() throws {
        let vc = CommandPaletteViewController()
        _ = try controls(vc)
        var results: [CommandPaletteResult] = []
        vc.onSelect = { results.append($0) }
        vc.selectItem(.agentDef(AgentDefinition(name: "review", inlinePrompt: "Review changes", role: "reviewer")))
        #expect(results.count == 1)
        guard case .spawnAgentDef(let def, let submitted, let role) = try #require(results.first) else {
            Issue.record("Expected custom agent launch")
            return
        }
        #expect(def.inlinePrompt == "Review changes")
        #expect(role == "reviewer")
        #expect(submitted == nil)
    }

    /// A saved prompt wins over the agent's own text, so what is typed still counts.
    @Test func aSavedPromptAsksForWhatToAddEvenWithTextOfItsOwn() throws {
        let vc = CommandPaletteViewController()
        let (_, prompt) = try controls(vc)
        var results: [CommandPaletteResult] = []
        vc.onSelect = { results.append($0) }
        vc.selectItem(.agentDef(AgentDefinition(name: "review", template: "check", inlinePrompt: "Old text")))
        #expect(results.isEmpty)
        #expect(prompt.enclosingScrollView?.isHidden == false)
    }

    @Test func browserSearchOpensImmediately() throws {
        let vc = CommandPaletteViewController()
        let items = CommandPaletteItem.buildItems(
            builtInVariants: [], agents: [], swarms: [], includeFiles: true)
        let views = descendants(vc.view)
        let search = try #require(views.compactMap { $0 as? NSTextField }.first { $0.isEditable && !$0.isBezeled })
        let table = try #require(views.compactMap { $0 as? NSTableView }.first)
        vc.setItems(items)
        #expect(table.numberOfRows == 3)
        var results: [CommandPaletteResult] = []
        vc.onSelect = { results.append($0) }

        search.stringValue = "browser"
        vc.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: search))
        #expect(table.numberOfRows == 2)
        _ = vc.control(search, textView: NSTextView(), doCommandBy: #selector(NSResponder.insertNewline(_:)))

        #expect(results.count == 1)
        guard case .openBrowserPane = try #require(results.first) else {
            Issue.record("Expected the Browser choice to open a browser immediately")
            return
        }
    }

    @Test func anEmptyPromptLaunchesAndAWorktreeAsksForItsName() throws {
        let vc = CommandPaletteViewController()
        let (name, prompt) = try controls(vc)
        var results: [CommandPaletteResult] = []
        var dismissals = 0
        vc.onSelect = { results.append($0) }
        vc.onDismiss = { dismissals += 1 }
        vc.selectItem(.builtIn(.codex))
        #expect(name.isHidden)
        _ = vc.textView(prompt, doCommandBy: #selector(NSResponder.insertNewline(_:)))
        guard case .spawnBuiltIn(_, let submitted, _) = try #require(results.first) else {
            Issue.record("Expected built-in launch")
            return
        }
        #expect(submitted == nil)
        results.removeAll()
        vc.selectItem(.builtIn(.worktree))
        #expect(!name.isHidden)
        #expect(prompt.enclosingScrollView?.isHidden == true)
        vc.handleEscape()
        vc.handleEscape()
        #expect(dismissals == 1)
        #expect(results.isEmpty)
        vc.selectItem(.files)
        vc.selectItem(.swarm(SwarmDefinition(name: "team")))
        #expect(results.count == 2)
    }

    /// The palette offered while a worktree is selected.
    private func nestedPalette() -> [CommandPaletteItem] {
        CommandPaletteItem.buildItems(
            builtInVariants: AgentVariant.variantsWithWorktree, agents: [], swarms: [],
            worktreeSubtitle: "Create in PurePoint", childWorktreeSubtitle: "Create under pu/integration")
    }

    private func searchControls(_ vc: CommandPaletteViewController) throws -> (NSTextField, NSTableView) {
        let views = descendants(vc.view)
        let field = try #require(views.compactMap { $0 as? NSTextField }.first { $0.isEditable && !$0.isBezeled })
        let table = try #require(views.compactMap { $0 as? NSTableView }.first)
        return (field, table)
    }

    /// Whether the name step names `destination` above its field.
    private func namesDestination(_ vc: CommandPaletteViewController, _ destination: String) -> Bool {
        descendants(vc.view).compactMap { $0 as? NSTextField }.contains {
            !$0.isEditable && $0.stringValue == destination
        }
    }

    @Test func typingWorktreeInsideAWorktreeCreatesATopLevelWorktree() throws {
        let vc = CommandPaletteViewController()
        vc.setItems(nestedPalette())
        let (search, table) = try searchControls(vc)
        let (name, prompt) = try controls(vc)
        var results: [CommandPaletteResult] = []
        vc.onSelect = { results.append($0) }

        search.stringValue = "worktree"
        vc.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: search))
        // Both worktree actions match. Enter takes Worktree, which creates at the project level
        // wherever the selection is, so creating several in a row never nests them.
        #expect(table.numberOfRows == 2)
        _ = vc.control(search, textView: NSTextView(), doCommandBy: #selector(NSResponder.insertNewline(_:)))
        #expect(namesDestination(vc, "Create in PurePoint"))
        #expect(!name.isHidden)
        #expect(prompt.enclosingScrollView?.isHidden == true)

        name.stringValue = "slice"
        enterName(vc, name)
        guard case .createWorktree(let submittedName, let nested) = try #require(results.first) else {
            Issue.record("Expected the Worktree choice to create a worktree")
            return
        }
        #expect(results.count == 1)
        #expect(submittedName == "slice")
        #expect(!nested)
    }

    @Test func choosingChildWorktreeNamesItUnderTheSelectedWorktree() throws {
        let vc = CommandPaletteViewController()
        let (name, prompt) = try controls(vc)
        var results: [CommandPaletteResult] = []
        vc.onSelect = { results.append($0) }
        let child = try #require(nestedPalette().first { $0.displayName == "Child Worktree" })

        vc.selectItem(child)
        #expect(!name.isHidden)
        #expect(prompt.enclosingScrollView?.isHidden == true)
        // The step says what it will create under before anything is sent.
        #expect(namesDestination(vc, "Create under pu/integration"))

        name.stringValue = "slice"
        enterName(vc, name)
        guard case .createWorktree(let submittedName, let nested) = try #require(results.first) else {
            Issue.record("Expected the Child Worktree choice to create a worktree")
            return
        }
        #expect(results.count == 1)
        #expect(submittedName == "slice")
        #expect(nested)
    }
}
