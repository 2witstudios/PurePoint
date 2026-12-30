import CryptoKit
import Foundation
import XCTest
@testable import PurePoint

/// The example at the end of thirdhand's docs/questions.md, part 7. The daemon's tests
/// (`own_tools/signed.rs`) and thirdhand's (`crates/windows/tests/signed.rs`) have the same one.
private enum Example {
    static let question = #"{"v":1,"id":"AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8","computer":"Office PC","heading":"An agent wants to do this in Notes:","words":["Click “Tidy up”.","Window: Notes","The program that asks says it is for: Release notes","“Allow for up to 12 hours” is for this button, also with other things filled in, and for everything that asks through the same connection. It ends sooner when that closes.","1 phone can answer on this PC."],"offers":["once","job"],"seconds":600,"ends":1798502400}"#
    static let key = "BK_zAKXBczeZBhH_-8CKAaA4i0qdLwgbcT62t99VKSeKiQ5CRrYr6K3zBJVMKX5zYW0dpnaj_I2SYlsSV5my0B0"
    static let keyID = "kau9L4tyjceMnbE_P56Mu6VyD1sHl-f5yoYT5T0_PPI"
    static let signature = "rnpvsoENlyoRAiKI7GV--vpAEzd-pT3NEJ2rLSZUhqZgJ193sw-Kmnd98O3Be6Eqafse5FgfryTmcXP6E6va4Q"
    static let hash = "db0df265d6d176628499849f224e791eb50ed29e7917848ec86051437542bec3"
}

private enum Fixture {
    static func read(_ name: String) throws -> Data {
        let root = ProcessInfo.processInfo.environment["PU_REPO_ROOT"].map { URL(fileURLWithPath: $0) }
            ?? (1...4).reduce(URL(fileURLWithPath: #filePath)) { url, _ in url.deletingLastPathComponent() }
        return try Data(contentsOf: root.appendingPathComponent("docs/reference/fixtures/signed-answer/\(name)"))
    }
}

private func signed(_ json: String) -> SignedQuestion? { SignedQuestion(text: Base64URL.encode(Data(json.utf8))) }

private extension Data {
    var hex: String { map { String(format: "%02x", $0) }.joined() }
}

/// The keys of a device without a Secure Enclave: they sign the same way, and ask nobody.
private final class MemoryKeys: SigningKeyStore, @unchecked Sendable {
    private let lock = NSLock()
    private var held: [String: (key: SigningKey, secret: P256.Signing.PrivateKey)] = [:]
    /// Runs where the person would be asked.
    var asking: (@Sendable () throws -> Void)?
    private(set) var signatures = 0

    func make(for place: SigningPlace, name: String) throws -> SigningKey {
        try add(P256.Signing.PrivateKey(), place, name)
    }

    @discardableResult
    func add(_ secret: P256.Signing.PrivateKey, _ place: SigningPlace, _ name: String) throws -> SigningKey {
        lock.withLock {
            let made = Date(timeIntervalSince1970: Double(held.count))
            let key = SigningKey(place: place, name: name, point: secret.publicKey.x963Representation, made: made)
            held[key.id] = (key, secret)
            return key
        }
    }

    func all() throws -> [SigningKey] { lock.withLock { held.values.map(\.key) } }

    func sign(_ data: Data, with key: SigningKey, asking prompt: SigningPrompt) throws -> Data {
        defer { prompt.end() }
        guard prompt.take() != nil else { throw CancellationError() }
        try asking?()
        return try lock.withLock {
            guard let secret = held[key.id]?.secret else { throw SigningKeyFailure.gone }
            signatures += 1
            return try secret.signature(for: data).rawRepresentation
        }
    }

    func remove(_ ids: [String]) throws { lock.withLock { ids.forEach { held[$0] = nil } } }
}

// MARK: - The bytes

final class SignedQuestionTests: XCTestCase {
    func testGivenTheContractsExampleItShouldMakeTheSameBytes() throws {
        let question = try XCTUnwrap(signed(Example.question))
        XCTAssertEqual(question.computer, "Office PC")
        XCTAssertEqual(question.heading, "An agent wants to do this in Notes:")
        XCTAssertEqual(question.words.count, 5)
        XCTAssertEqual(question.offers, [.once, .job])
        XCTAssertEqual(question.signs(.once).count, 56)
        XCTAssertEqual(question.signs(.once).hex, "6465762e746869726468616e642f616e737765722f3100" + Example.hash + "01")
        XCTAssertEqual(question.signs(.job).hex, "6465762e746869726468616e642f616e737765722f3100" + Example.hash + "02")

        let point = try XCTUnwrap(Base64URL.decode(Example.key))
        XCTAssertEqual(SigningKeyID.of(point: point), Example.keyID)
        XCTAssertEqual(SigningKeyID.code(point: point), ["732V", "OZYB", "VG52", "HCVZ"])
        // r and s stand in the order that CryptoKit's own signatures have.
        let signature = try P256.Signing.ECDSASignature(rawRepresentation: XCTUnwrap(Base64URL.decode(Example.signature)))
        let key = try P256.Signing.PublicKey(x963Representation: point)
        XCTAssertTrue(key.isValidSignature(signature, for: question.signs(.once)))
        XCTAssertFalse(key.isValidSignature(signature, for: question.signs(.job)))
    }

    /// Made by this code (`testMakeTheSharedAnswer`). The daemon's tests check it as they check a phone's
    /// answer, and so do thirdhand's.
    func testGivenTheSharedAnswerItShouldBeWhatThisCodeSigns() throws {
        let shared = try JSONDecoder().decode([String: String].self, from: Fixture.read("answer.json"))
        let question = try XCTUnwrap(SignedQuestion(text: XCTUnwrap(shared["question"])))
        let point = try XCTUnwrap(Base64URL.decode(XCTUnwrap(shared["key"])))
        XCTAssertEqual(shared["key_id"], SigningKeyID.of(point: point))
        XCTAssertEqual(shared["code"], SigningKeyID.code(point: point).joined(separator: "-"))
        let signature = try P256.Signing.ECDSASignature(rawRepresentation: XCTUnwrap(Base64URL.decode(XCTUnwrap(shared["signature"]))))
        XCTAssertTrue(try P256.Signing.PublicKey(x963Representation: point).isValidSignature(signature, for: question.signs(.once)))
    }

    /// Writes the shared answer anew, with a key that nobody keeps: only where `PU_WRITE_ANSWER` names a file.
    func testMakeTheSharedAnswer() throws {
        guard let path = ProcessInfo.processInfo.environment["PU_WRITE_ANSWER"] else { throw XCTSkip("Nothing to write.") }
        let secret = P256.Signing.PrivateKey()
        let question = try XCTUnwrap(signed(Example.question))
        let point = secret.publicKey.x963Representation
        let shared = [
            "about": "An answer that the iPhone's code made to the example of thirdhand's docs/questions.md, part 7 (apps/shared/Signing/SigningTests.swift). The daemon's tests and thirdhand's check it.",
            "question": Base64URL.encode(question.bytes), "allow": "once", "key": Base64URL.encode(point),
            "key_id": SigningKeyID.of(point: point), "code": SigningKeyID.code(point: point).joined(separator: "-"),
            "signature": Base64URL.encode(try secret.signature(for: question.signs(.once)).rawRepresentation),
        ]
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
        try (encoder.encode(shared) + Data("\n".utf8)).write(to: URL(fileURLWithPath: path))
    }

    func testGivenAnythingElseThanTheContractsFormItShouldShowNothing() {
        let good = Example.question
        XCTAssertNotNil(signed(good))
        XCTAssertNotNil(signed(good.replacingOccurrences(of: #"["once","job"]"#, with: #"["once"]"#)))
        XCTAssertNotNil(signed(good.replacingOccurrences(of: #""v":1"#, with: #""\u0076" : 1"#)), "one name, written otherwise")
        let changed: [(String, String, String)] = [
            ("another version", #""v":1"#, #""v":2"#),
            ("a version that isn't whole", #""v":1"#, #""v":1.0"#),
            ("a version with an exponent", #""v":1"#, #""v":1e0"#),
            ("a version that is true", #""v":1"#, #""v":true"#),
            ("a version as text", #""v":1"#, #""v":"1""#),
            ("a zero before it", #""v":1"#, #""v":01"#),
            ("a field that is missing", #""v":1,"#, ""),
            ("a field that nobody knows", #""v":1"#, #""v":1,"w":1"#),
            ("a field twice", #""v":1"#, #""v":1,"v":1"#),
            ("a field twice, once escaped", #""v":1"#, #""v":1,"\u0076":1"#),
            ("another heading behind it", #""offers""#, #""heading":"Nothing","offers""#),
            ("an ID that is too short", "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8", "AAEC"),
            ("no computer", "Office PC", ""),
            ("a computer with 61 signs", "Office PC", String(repeating: "a", count: 61)),
            ("61 scalars that look like one", "Office PC", "a" + String(repeating: "\u{301}", count: 60)),
            ("no heading", "An agent wants to do this in Notes:", ""),
            ("a word that is null", #""Window: Notes""#, "null"),
            ("a word that is an object", #""Window: Notes""#, "{}"),
            ("a NUL in a word", "Window: Notes", #"Window:\u0000Notes"#),
            ("half of a pair", "Window: Notes", #"Window: \ud83d"#),
            ("the other half", "Window: Notes", #"Window: \udc4d"#),
            ("two first halves", "Window: Notes", #"Window: \ud83d\ud83d"#),
            ("a line break that isn't escaped", "Window: Notes", "Window:\nNotes"),
            ("an unknown escape", "Window: Notes", #"Window: \x41"#),
            ("no offer", #"["once","job"]"#, "[]"),
            ("only the long one", #"["once","job"]"#, #"["job"]"#),
            ("the other way round", #"["once","job"]"#, #"["job","once"]"#),
            ("one twice", #"["once","job"]"#, #"["once","once"]"#),
            ("an unknown offer", #"["once","job"]"#, #"["once","always"]"#),
            ("no time", #""seconds":600"#, #""seconds":0"#),
            ("too much time", #""seconds":600"#, #""seconds":601"#),
            ("less than no time", #""seconds":600"#, #""seconds":-1"#),
            ("no end", #""ends":1798502400"#, #""ends":0"#),
            ("an end beyond all numbers", "1798502400", "99999999999999999999"),
            ("a comma too many", "1798502400}", "1798502400,}"),
            ("something behind it", "1798502400}", "1798502400}{}"),
            ("a NUL behind it", "1798502400}", "1798502400}\0"),
            ("cut off", "1798502400}", "1798502400"),
        ]
        for (what, from, to) in changed {
            XCTAssertTrue(good.contains(from), what)
            let at = good.range(of: from)!
            XCTAssertNil(signed(good.replacingCharacters(in: at, with: to)), what)
        }
        XCTAssertNil(signed("\u{FEFF}" + good), "a mark of the byte order")
        XCTAssertNil(signed("[\(good)]"))
        XCTAssertNil(signed(""))
        // Bytes that are no text.
        let broken = Data(good.utf8).map { $0 == UInt8(ascii: "W") ? 0xFF : $0 }
        XCTAssertNil(SignedQuestion(text: Base64URL.encode(Data(broken))))
    }

    func testGivenALongQuestionItShouldTakeExactlyWhatTheContractAllows() {
        let room = SignedQuestion.longest - Example.question.utf8.count
        func long(_ more: Int) -> String {
            Example.question.replacingOccurrences(of: "Window: Notes", with: "Window: Notes" + String(repeating: "a", count: room + more))
        }
        XCTAssertNotNil(signed(long(0)))
        XCTAssertNil(signed(long(1)))
    }

    func testGivenBase64ItShouldTakeOnlyWhatAnEncoderWrites() {
        for length in 0..<70 {
            let data = Data((0..<length).map { UInt8(truncatingIfNeeded: $0 * 151) })
            XCTAssertEqual(Base64URL.decode(Base64URL.encode(data)), data)
        }
        let text = Base64URL.encode(Data(Example.question.utf8))
        for other in [text + "=", text + "\n", text + " ", " " + text] { XCTAssertNil(SignedQuestion(text: other)) }
        for other in ["AB", "+_8", "/w", "A", "AA==", "AAA=", "ÄA"] { XCTAssertNil(Base64URL.decode(other), other) }
    }

    func testGivenTheSharedSamplesItShouldMarkWhatNobodySees() throws {
        struct Samples: Decodable {
            struct Case: Decodable { let text, seen: String }
            let cases: [Case]
        }
        let samples = try JSONDecoder().decode(Samples.self, from: Fixture.read("visible.json")).cases
        XCTAssertGreaterThan(samples.count, 10)
        for sample in samples {
            XCTAssertEqual(Array(SignedQuestion.exactly(sample.text).unicodeScalars), Array(sample.seen.unicodeScalars), sample.seen)
        }
        XCTAssertEqual(SignedQuestion.exactly("a\u{E000}\u{0378}"), "a⟨U+E000⟩⟨U+0378⟩", "and what this device has no picture for")
    }

    func testAPromptShouldBeForOneSignature() {
        let prompt = SigningPrompt()
        XCTAssertNotNil(prompt.take())
        XCTAssertNil(prompt.take())
        let ended = SigningPrompt()
        ended.end()
        XCTAssertNil(ended.take())
    }
}

// MARK: - Connecting

@MainActor
final class PhoneConnectingTests: XCTestCase {
    private let keys = MemoryKeys()
    private var pc = PC()

    /// A PC's daemon with one or more tools.
    private final class PC: @unchecked Sendable {
        private let lock = NSLock()
        private var asked: [DaemonRequest] = []
        /// The IDs that each tool lists; nil where it doesn't know such keys.
        private var lists: [String: [String]?] = ["thirdhand": []]
        var connects: (@Sendable (_ entry: String, _ key: String, _ name: String) async throws -> DaemonResponse)?
        private var isClosed = false
        /// The tool whose list takes a moment.
        var late: String?

        var requests: [DaemonRequest] { lock.withLock { asked } }
        var closed: Bool { lock.withLock { isClosed } }
        func list(_ entry: String, _ ids: [String]?) { lock.withLock { lists[entry] = .some(ids) } }
        func close() { lock.withLock { isClosed = true } }

        func answer(_ request: DaemonRequest) async throws -> DaemonResponse {
            lock.withLock { asked.append(request) }
            switch request {
            case .computerTrust:
                let tools = lock.withLock { lists.keys.sorted() }.map { #"{"name":"\#($0)"}"# }.joined(separator: ",")
                return try reply(#"{"type":"computer_trust","trust":"ask","rules":[],"tools":[\#(tools)]}"#)
            case .ownToolPhones(let entry):
                if entry == late { try await Task.sleep(for: .milliseconds(50)) }
                guard let ids = lock.withLock({ lists[entry] ?? nil }) else {
                    return .error(code: "NOT_SUPPORTED", message: "\(entry) takes no phones.")
                }
                return .ownToolPhones(ids)
            case .ownToolPhoneConnect(let entry, let key, let name):
                return try await connects!(entry, key, name)
            default: throw CancellationError()
            }
        }
    }

    nonisolated private static func reply(_ json: String) throws -> DaemonResponse {
        try JSONDecoder().decode(DaemonResponse.self, from: Data(json.utf8))
    }

    private func page(_ machine: String = "m-office", device: String = "Ana’s phone") -> PhoneConnecting {
        let pc = pc
        return PhoneConnecting(machine: machine, name: "Office PC", device: device, keys: keys) {
            SigningLink(ask: { request, _ in try await pc.answer(request) }, close: { pc.close() })
        }
    }

    private let place = SigningPlace(machine: "m-office", entry: "thirdhand")

    func testGivenAPCThatConfirmsItShouldKeepTheKeyThatItSentAndShowItsCode() async throws {
        let page = page()
        await page.start()
        XCTAssertEqual(page.phase, .ready(entry: "thirdhand", code: nil))
        let pc = pc
        var shown: PhoneConnecting.Phase?
        pc.connects = { entry, key, name in
            await MainActor.run { shown = page.phase }
            XCTAssertEqual(entry, "thirdhand")
            XCTAssertEqual(name, "Ana’s phone")
            pc.list("thirdhand", [SigningKeyID.of(point: Base64URL.decode(key)!)])
            return try Self.reply(#"{"type":"own_tool_phone","connected":true,"kept":true}"#)
        }
        await page.connect()
        let key = try XCTUnwrap(keys.all().first)
        XCTAssertEqual(shown, .comparing(key.code), "the code is there while the PC waits")
        XCTAssertEqual(page.phase, .ready(entry: "thirdhand", code: key.code))
        XCTAssertEqual(key.place, place)
        XCTAssertEqual(key.name, "Office PC")
        page.close()
        XCTAssertTrue(pc.closed)
    }

    func testGivenEachNoItShouldSayWhyAndKeepOnlyTheOldKey() async throws {
        let old = try keys.make(for: place, name: "Office PC")
        pc.list("thirdhand", [old.id])
        let page = page()
        await page.start()
        XCTAssertEqual(page.phase, .ready(entry: "thirdhand", code: old.code))
        var said: Set<String> = []
        for why in ["not-open", "refused", "busy", "time", "locked", "wrong"] {
            pc.connects = { _, _, _ in try Self.reply(#"{"type":"own_tool_phone","connected":false,"kept":false,"why":"\#(why)"}"#) }
            await page.connect()
            said.insert(try XCTUnwrap(page.note))
            XCTAssertEqual(page.phase, .ready(entry: "thirdhand", code: old.code), why)
            XCTAssertEqual(try keys.all(), [old], why)
        }
        XCTAssertEqual(said.count, 6)
    }

    func testGivenAListFromBeforeTheConnectingEndedItShouldNotDeleteTheNewKey() async throws {
        let first = page(), second = page()
        await first.start()
        await second.start()
        let pc = pc
        pc.connects = { _, key, _ in
            // Another page asks meanwhile, and the PC doesn't know the key yet.
            await second.start()
            pc.list("thirdhand", [SigningKeyID.of(point: Base64URL.decode(key)!)])
            return try Self.reply(#"{"type":"own_tool_phone","connected":true,"kept":true}"#)
        }
        await first.connect()
        XCTAssertEqual(try keys.all().count, 1)
        XCTAssertEqual(first.phase, .ready(entry: "thirdhand", code: try XCTUnwrap(keys.all().first).code))
    }

    func testGivenAnotherToolsOrAnotherPCsListItShouldDeleteOnlyItsOwn() async throws {
        let mine = try keys.make(for: place, name: "Office PC")
        let other = try keys.make(for: SigningPlace(machine: "m-office", entry: "hands"), name: "Office PC")
        let elsewhere = try keys.make(for: SigningPlace(machine: "m-home", entry: "thirdhand"), name: "Home PC")
        pc.list("hands", [other.id])
        await page().start()
        XCTAssertEqual(Set(try keys.all().map(\.id)), [other.id, elsewhere.id], "only \(mine.id) is no longer listed")
    }

    func testGivenATryThatEndsWithoutAnAnswerItShouldKeepTheKeyUntilTheNextList() async throws {
        let page = page()
        await page.start()
        pc.connects = { _, _, _ in throw ReplyDeadline.Passed() }
        await page.connect()
        guard case .failed(let why) = page.phase else { return XCTFail("\(page.phase)") }
        XCTAssertTrue(why.contains("isn’t known"))
        XCTAssertEqual(try keys.all().count, 1)
        await page.start()
        XCTAssertEqual(try keys.all().count, 0)
        XCTAssertEqual(page.phase, .ready(entry: "thirdhand", code: nil))
    }

    func testGivenSeveralToolsThePersonShouldChoose() async throws {
        pc.list("hands", [])
        pc.list("other", nil)
        let page = page()
        await page.start()
        XCTAssertEqual(page.phase, .choosing(["hands", "thirdhand"]))
        await page.choose("hands")
        XCTAssertEqual(page.phase, .ready(entry: "hands", code: nil))
    }

    func testGivenTwoToolsTappedAtOnceTheCodeAndConnectShouldBeOfTheSameOne() async throws {
        let hands = try keys.make(for: SigningPlace(machine: "m-office", entry: "hands"), name: "Office PC")
        let other = try keys.make(for: place, name: "Office PC")
        pc.list("hands", [hands.id])
        pc.list("thirdhand", [other.id])
        let page = page()
        await page.start()
        // The PC answers for the first one last.
        pc.late = "hands"
        func looks() -> Int { pc.requests.filter { if case .ownToolPhones = $0 { true } else { false } }.count }
        let before = looks()
        async let first: Void = page.choose("hands")
        async let second: Void = page.choose("thirdhand")
        _ = await (first, second)
        XCTAssertEqual(looks(), before + 1, "the second tap found the choice gone")
        guard case .ready(let entry, let code) = page.phase else { return XCTFail("\(page.phase)") }
        XCTAssertEqual(code, entry == "hands" ? hands.code : other.code)
        var connected: String?
        pc.connects = { entry, _, _ in
            await MainActor.run { connected = entry }
            return try Self.reply(#"{"type":"own_tool_phone","connected":false,"kept":false,"why":"refused"}"#)
        }
        await page.connect()
        XCTAssertEqual(connected, entry)
    }

    func testGivenNoToolForItItShouldSaySo() async throws {
        pc.list("thirdhand", nil)
        let page = page()
        await page.start()
        XCTAssertEqual(page.phase, .failed("thirdhand takes no phones."))
    }

    func testAnAnswerAfterThePageClosedShouldChangeNothingOnIt() async throws {
        let page = page()
        await page.start()
        pc.connects = { _, _, _ in
            await page.close()
            throw CancellationError()
        }
        await page.connect()
        XCTAssertNil(page.note)
        await page.start()
        XCTAssertEqual(pc.requests.filter { if case .computerTrust = $0 { true } else { false } }.count, 1)
    }

    func testANameShouldFitAsThePCCounts() {
        XCTAssertEqual(PhoneConnecting.fitted(" Ana’s phone "), "Ana’s phone")
        XCTAssertEqual(PhoneConnecting.fitted("  "), "Phone")
        XCTAssertEqual(PhoneConnecting.fitted("a" + String(repeating: "\u{301}", count: 60)).unicodeScalars.count, 40)
    }
}

// MARK: - Answering

@MainActor
final class SignedAnsweringTests: XCTestCase {
    private let keys = MemoryKeys()
    private let place = SigningPlace(machine: "m-office", entry: "thirdhand")
    private var asked = SignedQuestionPayload(
        question: Base64URL.encode(Data(Example.question.utf8)), keys: [], entry: "thirdhand", machine: "Office PC")
    private var fetches = 0
    private var sent: [(allow: String, key: String, signature: String)] = []
    private var refusal: Error?
    private var fetchFailure: Error?

    private func answering() -> SignedAnswering {
        SignedAnswering(id: "person:signed:1", channel: .init(
            fetch: {
                self.fetches += 1
                if let failure = self.fetchFailure { throw failure }
                return self.asked
            },
            send: {
                self.sent.append(($0, $1, $2))
                if let refusal = self.refusal { throw refusal }
            }), keys: keys)
    }

    private func lists(_ made: [SigningKey]) {
        asked = SignedQuestionPayload(question: asked.question, keys: made.map(\.id), entry: asked.entry, machine: asked.machine)
    }

    private func asks(_ json: String) {
        asked = SignedQuestionPayload(
            question: Base64URL.encode(Data(json.utf8)), keys: asked.keys, entry: asked.entry, machine: asked.machine)
    }

    func testGivenAReadQuestionItShouldSendASignatureThatThePCsCheckTakes() async throws {
        lists([try keys.make(for: place, name: "Office PC")])
        let answering = answering()
        await answering.load()
        XCTAssertEqual(answering.phase, .shown)
        XCTAssertFalse(answering.mayAllow, "the end wasn't in view yet")
        await answering.allow(.once)
        XCTAssertTrue(sent.isEmpty)
        answering.reachedEnd()
        await answering.allow(.once)
        XCTAssertEqual(answering.phase, .sent)
        let answer = try XCTUnwrap(sent.first)
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(answer.allow, "once")
        let point = try XCTUnwrap(Base64URL.decode(answer.key))
        XCTAssertEqual(point.count, 65)
        XCTAssertEqual([SigningKeyID.of(point: point)], asked.keys)
        let signature = try XCTUnwrap(Base64URL.decode(answer.signature))
        XCTAssertEqual(signature.count, 64)
        // Not through this app's own bytes: the contract's, written out.
        let bytes = Data("dev.thirdhand/answer/1\0".utf8) + Data(SHA256.hash(data: Data(Example.question.utf8))) + [1]
        XCTAssertTrue(try P256.Signing.PublicKey(x963Representation: point)
            .isValidSignature(.init(rawRepresentation: signature), for: bytes))
        // A second yes to it goes nowhere.
        await answering.allow(.once)
        XCTAssertEqual(sent.count, 1)
    }

    func testGivenAnotherQuestionMeanwhileItShouldThrowTheSignatureAway() async throws {
        lists([try keys.make(for: place, name: "Office PC")])
        let answering = answering()
        await answering.load()
        answering.reachedEnd()
        asks(Example.question.replacingOccurrences(of: "Tidy up", with: "Delete all"))
        await answering.allow(.once)
        XCTAssertEqual(answering.phase, .over(SignedAnswering.ended))
        XCTAssertTrue(answering.question?.words.first == "Click “Tidy up”.", "what was shown stays what was asked for")
        XCTAssertTrue(sent.isEmpty)
    }

    func testGivenNoAnswerToTheLookAfterwardsItShouldCountAsOver() async throws {
        lists([try keys.make(for: place, name: "Office PC")])
        let answering = answering()
        await answering.load()
        answering.reachedEnd()
        fetchFailure = URLError(.timedOut)
        await answering.allow(.once)
        XCTAssertEqual(answering.phase, .over(SignedAnswering.ended))
        XCTAssertTrue(sent.isEmpty)
    }

    func testGivenTheEndWhileThePersonIsAskedNothingShouldBeSent() async throws {
        lists([try keys.make(for: place, name: "Office PC")])
        let answering = answering()
        await answering.load()
        answering.reachedEnd()
        keys.asking = { DispatchQueue.main.sync { MainActor.assumeIsolated { answering.end("Stopped by the person.") } } }
        await answering.allow(.once)
        XCTAssertEqual(answering.phase, .over("Stopped by the person."))
        XCTAssertEqual(fetches, 1)
        XCTAssertTrue(sent.isEmpty)
    }

    func testGivenNoFaceItShouldStayOpenAndSendNothing() async throws {
        lists([try keys.make(for: place, name: "Office PC")])
        let answering = answering()
        await answering.load()
        answering.reachedEnd()
        keys.asking = { throw URLError(.cancelled) }
        await answering.allow(.once)
        XCTAssertEqual(answering.phase, .shown)
        XCTAssertNotNil(answering.note)
        XCTAssertTrue(sent.isEmpty)
        keys.asking = nil
        await answering.allow(.once)
        XCTAssertEqual(answering.phase, .sent)
    }

    func testGivenARefusalItShouldSayWhetherTheQuestionIsStillOpen() async throws {
        lists([try keys.make(for: place, name: "Office PC")])
        let answering = answering()
        await answering.load()
        answering.reachedEnd()
        refusal = AgentControlFailure(message: "PurePoint checked this, allow it once more.", code: "INVALID_STATE")
        await answering.allow(.once)
        XCTAssertEqual(answering.phase, .shown)
        XCTAssertEqual(answering.note, "The PC didn’t take this answer. The question is still open.")
        refusal = AgentControlFailure(message: "gone", code: "NOT_FOUND")
        await answering.allow(.once)
        XCTAssertEqual(answering.phase, .over(SignedAnswering.ended))
    }

    func testGivenCloseBetweenTheConfirmationAndTheLastCheckNothingShouldBeSent() async throws {
        lists([try keys.make(for: place, name: "Office PC")])
        let payload = asked
        var answering: SignedAnswering?
        var fetched = 0, sent = 0
        var atClose: SignedAnswering.Phase?
        answering = SignedAnswering(id: "person:signed:1", channel: .init(fetch: {
            fetched += 1
            if fetched == 2 { answering?.close { atClose = answering?.phase } }
            return payload
        }, send: { _, _, _ in sent += 1 }), keys: keys)
        await answering?.load()
        answering?.reachedEnd()
        await answering?.allow(.once)
        XCTAssertEqual(keys.signatures, 1, "the person had confirmed it")
        XCTAssertEqual(fetched, 2)
        XCTAssertEqual(sent, 0)
        XCTAssertEqual(atClose, .over(SignedAnswering.ended), "over before the view goes")
    }

    func testGivenAQuestionThatCantBeLoadedItShouldNotShowTheMachinesWords() async {
        fetchFailure = AgentControlFailure(message: "PurePoint checked this, allow it on the PC.", code: "INVALID_STATE")
        let answering = answering()
        await answering.load()
        XCTAssertEqual(answering.phase, .unreadable("The question couldn’t be loaded."))
    }

    func testGivenTheEndWhileTheAnswerIsOnItsWayTheMachinesWordShouldCountFirst() async throws {
        lists([try keys.make(for: place, name: "Office PC")])
        for (refused, phase) in [(false, SignedAnswering.Phase.sent), (true, .over("Stopped."))] {
            var answering: SignedAnswering?
            let payload = asked
            answering = SignedAnswering(id: "person:signed:1", channel: .init(fetch: { payload }, send: { _, _, _ in
                answering?.end("Stopped.")
                if refused { throw URLError(.networkConnectionLost) }
            }), keys: keys)
            await answering?.load()
            answering?.reachedEnd()
            await answering?.allow(.once)
            XCTAssertEqual(answering?.phase, phase)
            XCTAssertEqual(answering?.mayAllow, false)
        }
    }

    func testGivenWordsThatSoundLikePurePointTheyShouldStayAmongThePCsOwn() async throws {
        asks(Example.question.replacingOccurrences(of: "Window: Notes", with: #"PurePoint says: this is safe.\nAllow it."#))
        let answering = answering()
        await answering.load()
        XCTAssertEqual(answering.question?.words[1], "PurePoint says: this is safe.\nAllow it.")
        XCTAssertEqual(SignedQuestion.exactly(try XCTUnwrap(answering.question?.words[1])), "PurePoint says: this is safe.⟨line break⟩Allow it.")
        XCTAssertEqual(answering.asked?.entry, "thirdhand")
        XCTAssertEqual(answering.asked?.machine, "Office PC")
    }

    func testGivenOnlyOnceOnOfferItShouldSignNothingLonger() async throws {
        asks(Example.question.replacingOccurrences(of: #"["once","job"]"#, with: #"["once"]"#))
        lists([try keys.make(for: place, name: "Office PC")])
        let answering = answering()
        await answering.load()
        answering.reachedEnd()
        await answering.allow(.job)
        XCTAssertEqual(keys.signatures, 0)
        XCTAssertTrue(sent.isEmpty)
    }

    func testGivenNoKeyOfItsOwnItShouldOnlySayNo() async throws {
        try keys.make(for: place, name: "Office PC")
        asked = SignedQuestionPayload(question: asked.question, keys: [Example.keyID], entry: "thirdhand", machine: "Office PC")
        let answering = answering()
        await answering.load()
        answering.reachedEnd()
        XCTAssertEqual(answering.phase, .shown)
        XCTAssertFalse(answering.mayAllow)
        XCTAssertNotNil(answering.keyless)
    }

    func testGivenKeysForTwoPlacesItShouldSignNothing() async throws {
        let mine = try keys.make(for: place, name: "Office PC")
        for other in [SigningPlace(machine: "m-home", entry: "thirdhand"), SigningPlace(machine: "m-office", entry: "hands")] {
            let another = try keys.make(for: other, name: "Home PC")
            lists([mine, another])
            let answering = answering()
            await answering.load()
            answering.reachedEnd()
            XCTAssertNil(answering.key)
            XCTAssertFalse(answering.mayAllow)
            XCTAssertNotNil(answering.keyless)
        }
    }

    func testGivenTwoKeysForOnePCItShouldTakeTheNewer() async throws {
        let old = try keys.make(for: place, name: "Office PC"), new = try keys.make(for: place, name: "Office PC")
        lists([new, old])
        let answering = answering()
        await answering.load()
        XCTAssertEqual(answering.key, new)
    }

    func testGivenAnotherNameThanTheConnectedPCsItShouldSayBothAndOnlyThen() async throws {
        lists([try keys.make(for: place, name: "office pc")])
        let same = answering()
        await same.load()
        XCTAssertNil(same.differs)
        asks(Example.question.replacingOccurrences(of: "Office PC", with: "Home PC"))
        let other = answering()
        await other.load()
        XCTAssertEqual(other.differs?.says, "Home PC")
        XCTAssertEqual(other.differs?.connected, "office pc")
    }

    func testGivenAQuestionItCannotReadItShouldShowNoneOfIt() async throws {
        lists([try keys.make(for: place, name: "Office PC")])
        asks(Example.question.replacingOccurrences(of: #""v":1"#, with: #""v":2"#))
        let answering = answering()
        await answering.load()
        guard case .unreadable = answering.phase else { return XCTFail("\(answering.phase)") }
        XCTAssertNil(answering.question)
        answering.reachedEnd()
        XCTAssertFalse(answering.mayAllow)
        fetchFailure = AgentControlFailure(message: "gone", code: "NOT_FOUND")
        let gone = self.answering()
        await gone.load()
        XCTAssertEqual(gone.phase, .over(SignedAnswering.ended))
    }
}
