import Foundation
import Testing

@testable import PurePoint

/// A saved shortcut always wins, and no two actions ever end up sharing one — even when a new
/// action's default is a shortcut the user had already given to something else.
@MainActor
struct KeyBindingStateTests {
    private let workspaceToggle = KeyBinding(key: .character("\\"), modifiers: [.command, .option])

    private func expectNoSharedBindings(_ bindings: [HotkeyAction: KeyBinding]) {
        #expect(Set(bindings.values).count == bindings.count)
    }

    @Test func givenTheDefaultsShouldGiveEveryActionItsOwnShortcut() {
        let defaults = KeyBindingState.defaultBindings

        #expect(defaults.count == HotkeyAction.allCases.count)
        expectNoSharedBindings(defaults)
    }

    @Test func givenNoSavedShortcutsShouldUseEveryDefault() {
        let resolved = KeyBindingState.resolve(defaults: KeyBindingState.defaultBindings, overrides: [:])

        #expect(resolved == KeyBindingState.defaultBindings)
    }

    @Test func givenASavedShortcutOnANewActionsDefaultShouldKeepItAndMoveTheNewActionOff() {
        let resolved = KeyBindingState.resolve(
            defaults: KeyBindingState.defaultBindings,
            overrides: [.navAgents: workspaceToggle]
        )

        #expect(resolved[.navAgents] == workspaceToggle)
        #expect(resolved[.toggleWorkspaceSidebar] == HotkeyAction.navAgents.defaultBinding)
        #expect(resolved.count == HotkeyAction.allCases.count)
        expectNoSharedBindings(resolved)
    }

    @Test func givenChainedSavedShortcutsShouldStillGiveEveryActionItsOwnShortcut() {
        let newAgentDefault = HotkeyAction.newAgent.defaultBinding
        let openProjectDefault = HotkeyAction.openProject.defaultBinding

        let resolved = KeyBindingState.resolve(
            defaults: KeyBindingState.defaultBindings,
            overrides: [.newAgent: workspaceToggle, .openProject: newAgentDefault]
        )

        #expect(resolved[.newAgent] == workspaceToggle)
        #expect(resolved[.openProject] == newAgentDefault)
        #expect(resolved[.toggleWorkspaceSidebar] == openProjectDefault)
        #expect(resolved.count == HotkeyAction.allCases.count)
        expectNoSharedBindings(resolved)
    }

    @Test func givenASavedShortcutThatIsNobodysDefaultShouldLeaveTheOtherDefaultsAlone() {
        let custom = KeyBinding(key: .character("k"), modifiers: [.command, .control])

        let resolved = KeyBindingState.resolve(
            defaults: KeyBindingState.defaultBindings,
            overrides: [.toggleWorkspaceSidebar: custom]
        )

        var expected = KeyBindingState.defaultBindings
        expected[.toggleWorkspaceSidebar] = custom
        #expect(resolved == expected)
    }

    // MARK: Shortcuts saved by the character Shift gives

    private func shifted(_ character: Character) -> KeyBinding {
        KeyBinding(key: .character(character), modifiers: [.command, .shift])
    }

    private func usKeyboard(_ character: Character) -> Character? {
        ["{": "[", "}": "]", "?": "/"][character]
    }

    private func save(_ bindings: [HotkeyAction: KeyBinding], in defaults: UserDefaults) throws {
        let saved = Dictionary(uniqueKeysWithValues: bindings.map { ($0.rawValue, $1) })
        defaults.set(try JSONEncoder().encode(saved), forKey: "PP_customKeyBindings")
    }

    @Test func givenAShortcutSavedShiftedShouldNameItsKeyAndMoveTheDefaultItClashedWith() {
        let saved = KeyBindingState.unshift([.newAgent: shifted("{")], unshifted: usKeyboard)
        let resolved = KeyBindingState.resolve(defaults: KeyBindingState.defaultBindings, overrides: saved)

        #expect(resolved[.newAgent] == HotkeyAction.previousTab.defaultBinding)
        #expect(resolved[.previousTab] == HotkeyAction.newAgent.defaultBinding)
        expectNoSharedBindings(resolved)
    }

    @Test func givenAShortcutWhoseKeyIsNotCertainShouldKeepIt() {
        let saved: [HotkeyAction: KeyBinding] = [
            .newAgent: shifted("!"),
            // Without Shift, "{" is what the key itself types.
            .openProject: KeyBinding(key: .character("{"), modifiers: [.command]),
            .settings: KeyBinding(key: .special(.space), modifiers: [.command, .shift]),
        ]

        #expect(KeyBindingState.unshift(saved, unshifted: usKeyboard) == saved)
    }

    @Test func givenTheKeyAlreadySavedForAnotherActionShouldLeaveItThere() {
        let converted = KeyBindingState.unshift(
            [.newAgent: shifted("{"), .openProject: shifted("[")], unshifted: usKeyboard)

        #expect(converted == [.openProject: shifted("[")])
    }

    @Test func givenSavedShortcutsShouldConvertThemOnceAndSaveThem() throws {
        let suite = "KeyBindingStateTests.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        try save([.toggleSidebar: shifted("?")], in: defaults)

        #expect(KeyBindingState(defaults: defaults, unshifted: usKeyboard).binding(for: .toggleSidebar) == shifted("/"))
        #expect(KeyBindingState(defaults: defaults, unshifted: { _ in nil }).binding(for: .toggleSidebar) == shifted("/"))

        // Recorded since, on a keyboard with a "{" key: it stays.
        KeyBindingState(defaults: defaults, unshifted: usKeyboard).setBinding(shifted("{"), for: .toggleSidebar)
        #expect(KeyBindingState(defaults: defaults, unshifted: usKeyboard).binding(for: .toggleSidebar) == shifted("{"))
    }
}
