import Foundation

/// What the demo shows: made-up machines, projects, agents and chats. `DemoMachines` serves them.
nonisolated enum DemoContent {
    typealias Frame = [String: Any]

    static let connect = "Connect a computer"

    struct Machine: Sendable {
        let id: String
        let name: String
    }
    static let machines = [
        Machine(id: "demo-studio", name: "Mac Studio"), Machine(id: "demo-macbook", name: "MacBook Pro"),
        Machine(id: "demo-server", name: "Linux Server"),
    ]

    struct Project: Sendable {
        let machine: String
        let name: String
        var root: String { "/code/" + name }
    }
    static let projects = [
        Project(machine: "demo-studio", name: "storefront"), Project(machine: "demo-macbook", name: "mobile-app"),
        Project(machine: "demo-server", name: "payments-api"),
    ]

    struct Worktree: Sendable {
        let id: String
        let project: String
        let branch: String
        var path: String { project + "/.pu/worktrees/" + id }
    }
    static let worktrees = [
        Worktree(id: "wt-checkout", project: "/code/storefront", branch: "faster-checkout"),
        Worktree(id: "wt-dark", project: "/code/mobile-app", branch: "dark-mode"),
        Worktree(id: "wt-refunds", project: "/code/payments-api", branch: "refund-webhooks"),
    ]

    struct Agent: Sendable {
        enum State: Sendable { case idle, working, finished, permission, question }
        let id: String
        var name: String
        let type: String
        let project: String
        let worktree: String?
        var state: State
        var isTerminal: Bool { type == "terminal" }
    }
    static let agents = [
        Agent(id: "ag-checkout", name: "Speed up checkout", type: "claude", project: "/code/storefront", worktree: "wt-checkout", state: .finished),
        Agent(id: "ag-tests", name: "Checkout tests", type: "codex", project: "/code/storefront", worktree: "wt-checkout", state: .finished),
        Agent(id: "ag-search", name: "Search filters", type: "claude", project: "/code/storefront", worktree: nil, state: .finished),
        Agent(id: "ag-dark", name: "Dark mode polish", type: "claude", project: "/code/mobile-app", worktree: "wt-dark", state: .finished),
        Agent(id: "ag-onboard", name: "Onboarding flow", type: "codex", project: "/code/mobile-app", worktree: nil, state: .question),
        Agent(id: "ag-refund", name: "Refund webhooks", type: "claude", project: "/code/payments-api", worktree: "wt-refunds", state: .permission),
        Agent(id: "ag-term", name: "Test run", type: "terminal", project: "/code/payments-api", worktree: "wt-refunds", state: .idle),
        Agent(id: "ag-docs", name: "Update API docs", type: "codex", project: "/code/payments-api", worktree: nil, state: .finished),
    ]

    static let agentNames = ["claude": "Claude Code", "codex": "Codex", "opencode": "OpenCode", "terminal": "Terminal"]

    // MARK: Chats

    static func item(_ id: String, _ type: String, turn: String = "t0", status: String = "completed", _ more: Frame) -> Frame {
        ["id": id, "turn_id": turn, "status": status, "type": type].merging(more) { $1 }
    }
    private static func user(_ id: String, _ text: String) -> Frame { item(id, "user_message", ["text": text]) }
    private static func said(_ id: String, _ text: String) -> Frame { item(id, "assistant_message", ["text": text]) }
    private static func ran(_ id: String, _ command: String, _ output: String) -> Frame {
        item(id, "command", ["command": command, "output": output, "exit_code": 0])
    }
    private static func changed(_ id: String, _ path: String, _ kind: String, _ diff: String) -> Frame {
        item(id, "file_change", ["changes": [["path": path, "kind": kind, "diff": diff]]])
    }

    static func chat(_ agent: String) -> [Frame] {
        switch agent {
        case "ag-checkout": [
            user("u1", "Checkout feels slow on phones. Find out why and fix it."),
            said("a1", "The shipping quote blocks the whole page. I'll load it in the background and show the form right away."),
            item("p1", "plan", ["entries": [
                ["text": "Profile checkout on a slow connection", "status": "completed"],
                ["text": "Load shipping quotes in the background", "status": "completed"],
                ["text": "Run the checkout tests", "status": "completed"],
            ]]),
            changed("f1", "src/checkout/Checkout.tsx", "modify", "-const quote = await getQuote(cart)\n+const quote = useQuote(cart)\n return <Form quote={quote} />"),
            ran("c1", "npm test checkout", "48 passed"),
            said("a2", "Done. The form now appears in **0.8 s instead of 3.1 s** on a slow connection, and all 48 checkout tests pass."),
            user("u2", "Nice. Add a test so it can't come back."),
            changed("f2", "tests/checkout-speed.test.ts", "add", "+test('form shows before the quote', async () => {\n+  slowQuote(5000)\n+  await expect(form()).toBeVisible()\n+})"),
            said("a3", "Added. The build now fails if:\n\n- the form waits on a shipping quote\n- checkout takes longer than **1 second** to appear"),
        ]
        case "ag-tests": [
            user("u1", "Cover the empty cart and expired card cases."),
            changed("f1", "tests/checkout.test.ts", "modify", "+test('an empty cart has no pay button', …)\n+test('an expired card says so', …)"),
            ran("c1", "npm test checkout", "50 passed"),
            said("a1", "Both cases are covered. An expired card used to show a blank error, so I fixed the message too."),
        ]
        case "ag-search": [
            user("u1", "Let people filter search results by size and colour."),
            said("a1", "Filters work and stay in the address, so a filtered page can be shared. Results update without reloading."),
        ]
        case "ag-dark": [
            user("u1", "The settings screen is hard to read in dark mode."),
            changed("f1", "app/Settings.swift", "modify", "-.foregroundStyle(.gray)\n+.foregroundStyle(.secondary)"),
            said("a1", "Labels now meet the contrast guidelines in both modes. I checked all 14 settings rows."),
        ]
        case "ag-onboard": [
            user("u1", "Make onboarding shorter."),
            said("a1", "It has five screens today. Two of them can go without losing anything. One choice is yours."),
        ]
        case "ag-refund": [
            user("u1", "Retry failed refund webhooks, and make sure we never refund twice."),
            changed("f1", "src/webhooks/retry.ts", "modify", "+const delay = Math.min(1000 * 2 ** attempt, 300_000)\n+headers['Idempotency-Key'] = refund.id"),
            ran("c1", "npm test", "71 passed"),
            said("a1", "Retries now back off from 1 second to 5 minutes, and every refund carries an **idempotency key**, so a repeat delivery can't pay out twice.\n\nAll 71 tests pass. I'm ready to push the branch."),
        ]
        case "ag-docs": [
            user("u1", "Document the refunds endpoint."),
            changed("f1", "docs/refunds.md", "add", "+# Refunds\n+\n+`POST /refunds` returns the refund and its status."),
            said("a1", "The new page has a request, a response and every error code. The examples run in the test suite, so they stay right."),
        ]
        default: []
        }
    }

    static func request(_ agent: String) -> Frame? {
        switch agent {
        case "ag-refund": [
            "id": "ask-refund", "turn_id": "t0", "kind": "command", "title": "Run a command", "detail": "git push origin refund-webhooks",
            "reason": "Push the finished branch so you can review it.", "status": "pending",
            "options": [
                ["id": "once", "label": "Allow once", "kind": "allow_once"], ["id": "deny", "label": "Deny", "kind": "deny"],
            ],
        ]
        case "ag-onboard": [
            "id": "ask-onboard", "turn_id": "t0", "kind": "question", "title": "A question", "status": "pending", "options": [Frame](),
            "questions": [[
                "id": "signup", "header": "Sign-up", "question": "When should people create an account?",
                "options": [
                    ["label": "At the end", "description": "They see the app first"], ["label": "At the start", "description": "As it is today"],
                ],
            ] as Frame],
        ]
        default: nil
        }
    }

    /// What an agent does once its request is answered.
    static func answered(_ agent: String, allowed: Bool, answer: String?) -> (command: (String, String)?, reply: String) {
        switch agent {
        case "ag-refund" where allowed:
            (("git push origin refund-webhooks", "branch 'refund-webhooks' pushed to origin"), "Pushed. The branch is ready for you to review.")
        case "ag-refund": (nil, "OK, I won't push. The branch stays on this machine.")
        case "ag-onboard": (nil, "\(answer ?? "At the end") it is. Onboarding is now three screens.")
        default: (nil, "Thanks.")
        }
    }

    static func reply(agent: String, project: String) -> String {
        """
        This is a demo, so no real agent is running here. On your own computer, \(agent) would now:

        - read the code in **\(project)**
        - make the change and run your tests
        - show you the diff, and ask before anything risky

        Choose **\(connect)** to use it with your own projects.
        """
    }

    // MARK: Git

    /// The agent whose work is committed: it asks to push it.
    static let committed = "ag-refund"

    struct Change: Sendable {
        let path: String
        let isNew: Bool
        /// Its lines, as a diff has them: marked "+", "-" or " ".
        let lines: [String]
        var added: Int { lines.filter { $0.hasPrefix("+") }.count }
        var removed: Int { lines.filter { $0.hasPrefix("-") }.count }
        /// The file after the change.
        var text: String { lines.filter { !$0.hasPrefix("-") }.map { $0.dropFirst() + "\n" }.joined() }
        var patch: String {
            let old = isNew ? "/dev/null" : "a/" + path, before = lines.count - added, after = lines.count - removed
            return """
                diff --git a/\(path) b/\(path)
                --- \(old)
                +++ b/\(path)
                @@ -\(before == 0 ? 0 : 1),\(before) +\(after == 0 ? 0 : 1),\(after) @@

                """ + lines.map { $0 + "\n" }.joined()
        }
    }

    /// The files an agent's chat says it changed.
    static func changes(_ agent: String) -> [Change] {
        chat(agent).flatMap { $0["changes"] as? [Frame] ?? [] }.compactMap { change in
            guard let path = change["path"] as? String, let diff = change["diff"] as? String else { return nil }
            return Change(path: path, isNew: change["kind"] as? String == "add", lines: diff.components(separatedBy: "\n"))
        }
    }

    /// What git says in a checkout on main's commit, with `changes` not committed yet.
    static func git(_ args: [String], changes: [Change]) -> String {
        let commit = String(repeating: "d", count: 40)
        if args.contains("rev-parse") { return (args.contains("--abbrev-ref") ? "main" : commit) + "\n" }
        if args.contains("merge-base") { return commit + "\n" }
        if args.contains("for-each-ref") { return "main\n" }
        if args.contains("rev-list") { return "0\n" }
        if args.contains("status") { return changes.map { ($0.isNew ? "A  " : " M ") + $0.path + "\0" }.joined() }
        // Nothing is staged, and no commit differs from another.
        guard args.contains("diff"), !args.contains("--cached"), !args.contains(commit) else { return "" }
        let paths = args.firstIndex(of: "--").map { args[($0 + 1)...] } ?? []
        let asked = paths.isEmpty ? changes : changes.filter { paths.contains($0.path) }
        if args.contains("--name-status") { return asked.map { ($0.isNew ? "A" : "M") + "\0\($0.path)\0" }.joined() }
        if args.contains("--numstat") { return asked.map { "\($0.added)\t\($0.removed)\t\($0.path)\0" }.joined() }
        return asked.map(\.patch).joined()
    }

    // MARK: The terminal

    static func prompt(_ agent: Agent) -> String {
        let project = agent.project.split(separator: "/").last ?? ""
        let branch = worktrees.first { $0.id == agent.worktree }?.branch ?? "main"
        return "\u{1B}[36m\(project)\u{1B}[0m \u{1B}[2m\(branch)\u{1B}[0m $ "
    }
    private static let testRun: String = {
        let green = "\u{1B}[32m", dim = "\u{1B}[2m", bold = "\u{1B}[1m", off = "\u{1B}[0m"
        let files = [("refunds/create", 12), ("refunds/partial", 8), ("webhooks/verify", 15), ("webhooks/retry", 9), ("ledger/balance", 21), ("ledger/export", 6)]
        return (files.map { " \(green)✓\(off) \($0.0).test.ts \(dim)(\($0.1))\(off)" }
            + ["", " \(bold)Tests\(off)  \(green)71 passed\(off) (71)"]).joined(separator: "\r\n")
    }()
    /// What a new terminal shows: a finished test run, or nothing yet.
    static func screen(_ agent: Agent) -> String {
        agent.id == "ag-term" ? prompt(agent) + "npm test\r\n\(testRun)\r\n\r\n" + prompt(agent) : prompt(agent)
    }
    static func output(_ command: String) -> String {
        switch command {
        case "": ""
        case "npm test": testRun + "\r\n"
        case "ls": "README.md  package.json  src  tests\r\n"
        case "git status": "nothing to commit, working tree clean\r\n"
        case "clear": "\u{1B}[2J\u{1B}[H"
        default: "This is a demo terminal. Try npm test, ls or git status.\r\n"
        }
    }

    // MARK: Files

    static func files(_ project: String) -> [String: String] {
        [
            "README.md": "# \(project)\n\nA sample project for the PurePoint demo.\n",
            "package.json": "{\n  \"name\": \"\(project)\",\n  \"scripts\": { \"test\": \"vitest run\" }\n}\n",
            "src/index.ts": "export function hello(name: string) {\n  return `Hello, ${name}`\n}\n",
            "tests/index.test.ts": "import { hello } from '../src'\n\ntest('says hello', () => {\n  expect(hello('Ada')).toBe('Hello, Ada')\n})\n",
        ]
    }
}
