#if os(macOS)
import Carbon.HIToolbox
import Foundation

// The Mac side of correcting shortcuts saved by the character Shift gives; apart from
// `KeyBinding.swift` because Carbon has an `EventModifiers` too.

extension KeyBinding {
    /// The character that shortcuts saved before the recorder read unshifted keys should have for
    /// `shifted`: "[" for "{". The key depends on the keyboard ("?" is ⇧/ on a US one, ⇧, on a
    /// French one), so nil unless every keyboard layout the person has on agrees.
    static func unshifted(_ shifted: Character) -> Character? {
        let filter = [kTISPropertyInputSourceType as String: kTISTypeKeyboardLayout as Any] as CFDictionary
        var layouts = TISCreateInputSourceList(filter, false)?.takeRetainedValue() as? [TISInputSource] ?? []
        // The layout under an input method, such as Japanese, is not in that list.
        if let current = TISCopyCurrentKeyboardLayoutInputSource()?.takeRetainedValue() { layouts.append(current) }

        let bases = Set(layouts.flatMap { keysTyping(shifted, in: $0) })
        return bases.count == 1 ? bases.first : nil
    }

    /// What each key of `layout` that types `shifted` with Shift held types without it.
    private static func keysTyping(_ shifted: Character, in layout: TISInputSource) -> [Character] {
        guard let property = TISGetInputSourceProperty(layout, kTISPropertyUnicodeKeyLayoutData) else { return [] }
        let data = Unmanaged<CFData>.fromOpaque(property).takeUnretainedValue() as Data
        return data.withUnsafeBytes { bytes in
            guard let keys = bytes.bindMemory(to: UCKeyboardLayout.self).baseAddress else { return [] }
            func character(_ keyCode: UInt16, shift: Bool) -> Character? {
                var deadKeys: UInt32 = 0
                var length = 0
                var typed = [UniChar](repeating: 0, count: 4)
                UCKeyTranslate(
                    keys, keyCode, UInt16(kUCKeyActionDown), shift ? UInt32(shiftKey >> 8) : 0,
                    UInt32(LMGetKbdType()), 0, &deadKeys, typed.count, &length, &typed)
                return String(utf16CodeUnits: typed, count: length).lowercased().first
            }
            // The typing keys, then ¥ and _ of a Japanese keyboard; not the numeric pad.
            return (Array(0...50) + [UInt16(kVK_JIS_Yen), UInt16(kVK_JIS_Underscore)]).compactMap { keyCode in
                guard specialKey(from: keyCode) == nil, character(keyCode, shift: true) == shifted else { return nil }
                return character(keyCode, shift: false)
            }
        }
    }
}
#endif
