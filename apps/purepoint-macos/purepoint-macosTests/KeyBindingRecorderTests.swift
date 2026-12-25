#if os(macOS)
    import AppKit
    import Testing

    @testable import PurePoint

    /// A shortcut recorded with Shift names the key as the default bindings do ("[", not "{"), so a
    /// conflict with a default is found. Key codes are those of a US keyboard.
    @MainActor
    struct KeyBindingRecorderTests {
        private func keyDown(_ keyCode: UInt16, _ characters: String, _ flags: NSEvent.ModifierFlags) throws -> NSEvent
        {
            try #require(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: 0, context: nil,
                    characters: characters, charactersIgnoringModifiers: characters, isARepeat: false, keyCode: keyCode)
            )
        }

        @Test func givenShiftedBracketsShouldRecordTheDefaultTabShortcuts() throws {
            let left = try keyDown(33, "{", [.command, .shift])
            let right = try keyDown(30, "}", [.command, .shift])

            #expect(KeyBinding.from(event: left) == HotkeyAction.previousTab.defaultBinding)
            #expect(KeyBinding.from(event: right) == HotkeyAction.nextTab.defaultBinding)
        }

        @Test func givenARecordedShiftedKeyShouldMatchTheSameKeyPress() throws {
            let event = try keyDown(33, "{", [.command, .shift])
            let binding = try #require(KeyBinding.from(event: event))

            #expect(binding.matches(event))
            #expect(!binding.matches(try keyDown(33, "[", [.command])))
        }

        @Test func givenABindingNamedByItsShiftedCharacterShouldNotMatch() throws {
            let shifted = KeyBinding(key: .character("{"), modifiers: [.command, .shift])

            #expect(!shifted.matches(try keyDown(33, "{", [.command, .shift])))
        }

        /// Needs a US keyboard among those the test machine has on, as the tests above do.
        @Test func givenAShiftedCharacterShouldFindItsKeyOnThisKeyboard() {
            #expect(KeyBinding.unshifted("{") == "[")
            #expect(KeyBinding.unshifted("[") == nil)
        }

        @Test func givenAShiftedLetterShouldRecordItLowercased() throws {
            let event = try keyDown(2, "D", [.command, .shift])

            #expect(KeyBinding.from(event: event) == HotkeyAction.splitRight.defaultBinding)
        }
    }
#endif
