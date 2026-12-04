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

    @Test func preferenceDefaultsOnAndPersistsOff() throws {
        let suite = "CommandPaletteNamingTests.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let settings = SettingsState(defaults: defaults)
        #expect(settings.usePointGuardNames)
        settings.usePointGuardNames = false
        #expect(!SettingsState(defaults: defaults).usePointGuardNames)
        settings.usePointGuardNames = true
        #expect(SettingsState(defaults: defaults).usePointGuardNames)
    }

    @Test func individualLaunchesRequireNameBeforePromptAndPreserveDrafts() throws {
        let items: [CommandPaletteItem] = AgentVariant.allVariants.map { .builtIn($0) }
            + [.agentDef(AgentDefinition(name: "custom", command: "my-command"))]
        for item in items {
            let vc = CommandPaletteViewController()
            vc.usePointGuardNames = false
            let (name, prompt) = try controls(vc)
            var results: [CommandPaletteResult] = []
            vc.onSelect = { results.append($0) }
            vc.selectItem(item)
            #expect(!name.isHidden)
            #expect(prompt.enclosingScrollView?.isHidden == true)
            name.stringValue = " \n "
            enterName(vc, name)
            #expect(results.isEmpty)
            #expect(!name.isHidden)
            name.stringValue = "  Fix Auth  "
            enterName(vc, name)
            #expect(name.isHidden)
            #expect(prompt.enclosingScrollView?.isHidden == false)
            prompt.string = "Investigate login"
            vc.handleEscape()
            #expect(!name.isHidden)
            #expect(name.stringValue == "Fix Auth")
            vc.handleEscape()
            #expect(results.isEmpty)
            vc.selectItem(item)
            #expect(name.stringValue == "Fix Auth")
            enterName(vc, name)
            #expect(prompt.string == "Investigate login")
            _ = vc.textView(prompt, doCommandBy: #selector(NSResponder.insertNewline(_:)))
            #expect(results.count == 1)
            switch try #require(results.first) {
            case .spawnBuiltIn(_, let submittedPrompt, let submittedName),
                 .spawnAgentDef(_, let submittedPrompt, let submittedName):
                #expect(submittedPrompt == "Investigate login")
                #expect(submittedName == "Fix Auth")
            default: Issue.record("Expected individual launch")
            }
        }
    }

    @Test func inlinePromptRequiresNameAndThenLaunchesWithoutPromptStep() throws {
        let vc = CommandPaletteViewController()
        vc.usePointGuardNames = false
        let (name, prompt) = try controls(vc)
        var results: [CommandPaletteResult] = []
        vc.onSelect = { results.append($0) }
        vc.selectItem(.agentDef(AgentDefinition(name: "review", inlinePrompt: "Review changes")))
        #expect(results.isEmpty)
        name.stringValue = "Review Auth"
        enterName(vc, name)
        #expect(prompt.enclosingScrollView?.isHidden == true)
        guard case .spawnAgentDef(let def, let submittedPrompt, let submittedName) = try #require(results.first) else {
            Issue.record("Expected custom agent launch")
            return
        }
        #expect(def.inlinePrompt == "Review changes")
        #expect(submittedPrompt == nil)
        #expect(submittedName == "Review Auth")
    }

    @Test func browserSearchOpensImmediatelyEvenWhenAutomaticNamingIsOff() throws {
        let vc = CommandPaletteViewController()
        let items = CommandPaletteItem.buildItems(
            builtInVariants: [], agents: [], swarms: [], includeFiles: true)
        let views = descendants(vc.view)
        let search = try #require(views.compactMap { $0 as? NSTextField }.first { $0.isEditable && !$0.isBezeled })
        let table = try #require(views.compactMap { $0 as? NSTableView }.first)
        vc.setItems(items)
        #expect(table.numberOfRows == 2)
        vc.usePointGuardNames = false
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

    @Test func automaticNamingAndNonAgentActionsKeepExistingFlow() throws {
        let vc = CommandPaletteViewController()
        let (name, prompt) = try controls(vc)
        var results: [CommandPaletteResult] = []
        var dismissals = 0
        vc.onSelect = { results.append($0) }
        vc.onDismiss = { dismissals += 1 }
        vc.selectItem(.builtIn(.codex))
        #expect(name.isHidden)
        _ = vc.textView(prompt, doCommandBy: #selector(NSResponder.insertNewline(_:)))
        guard case .spawnBuiltIn(_, _, let submittedName) = try #require(results.first) else {
            Issue.record("Expected built-in launch")
            return
        }
        #expect(submittedName == nil)
        results.removeAll()
        vc.usePointGuardNames = false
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
