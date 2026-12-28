import Foundation

/// What Settings › Machines & devices says (V5): one line and a status per machine, phone and
/// tablet, what a device may do in plain words, and the changes its access card signs. Pure, so
/// it is tested without a view. Machines are full members with no presets (V5.1); only phones and
/// tablets have an access level. One table with Windows (`ui/src/model/machinesPage.ts`):
/// `docs/reference/fixtures/machines-page/page.json`.
nonisolated enum MachinesPage {
    /// What this app calls the device it runs on.
    #if os(macOS)
    static let thisMachine = "This Mac"
    #else
    static let thisMachine = "This iPad"
    #endif

    // MARK: - Words (the fixture's `words`)

    /// The page's other words, the same on Windows. `text` fills in the machine it runs on.
    enum Words {
        static let hubMakeOpen = "Make It the Hub…"
        static let hubMakeTitle = "Make <here> the hub?"
        static let hubMakeText =
            "The other machines and your phones connect through <here>. Keep it on, and on a network they can all reach."
        static let hubMakeReplaces = "It replaces <hub>."
        static let hubMakeConfirm = "Make It the Hub"
        static let hubStopOpen = "Stop Being the Hub…"
        static let hubStopTitle = "Stop using <here> as the hub?"
        static let hubStopText =
            "The other machines and your phones lose it. Those that can't reach each other directly lose touch until another machine is the hub."
        static let hubStopConfirm = "Stop Being the Hub"
        static let adminConfirm = "Make Admin"
        static let adminText =
            "You need this only when you can't use <admins>. <this> can then do everything an admin can, and make other machines admins. The key was shown once, on the machine where the mesh was made."
        static let adminDone = "<this> is now an admin. Machines that are off find out when they are back on."
        static let adminConfirmAdded = "Use the Key"
        static let adminTextAdded =
            "<this> is already an admin. With the mesh's recovery key it can also make other machines admins, and only the key can remove it. The key was shown once, on the machine where the mesh was made."
        static let adminDoneAdded =
            "<this> can now make other machines admins. Machines that are off find out when they are back on."
        static let role = "Role"
        static let roleAdded = "Admin, added by <admin>"
        static let roleFounding = "Admin, can only be removed with the recovery key"
        static let roleNone = "Not an admin"
        static let adminBadge = "Admin"
        static let letInShort = "By an agent"
        static let letInAgent = "The agent “<name>”"
        static let letInSomeAgent = "An agent"
        static let letInMember =
            "<agent> let <name> in on <time>, while “Never ask me” was on. If you don't want it there, remove it from the mesh."
        static let letInAdmin =
            "<agent> made <name> an admin on <time>, while “Never ask me” was on. If you don't want that, end its admin role or remove it from the mesh."
        static let letInHere =
            "<agent> had <here> join this mesh on <time>, while “Never ask me” was on. If you don't want that, leave the mesh."
        static let confirmTitle = "Phones and machines that can't answer for you on <name> yet"
        static let confirmText =
            "They're in your mesh. Until you confirm one here, it can't answer the questions that only you can, turn “Never ask me” on, or add or change your tools and skills. Confirming a machine covers the agents on it too, and whatever others tell them there. An agent on another machine may have let one in, so leave out what you don't know."
        static let confirmAll = WhoseWords.all
        static let confirmChosen = WhoseWords.chosen
        static let confirmOne = "It's Mine"
        static let confirmMeans =
            "If you confirm it, it can answer every later question here, turn “Never ask me” on, and add or change your tools and skills, until you take that back in Settings."
        static let confirmCovers =
            "That goes for the agents on it too, and for whatever others tell them there."
        static let confirmCareful =
            "An agent on another machine may have let it in, so confirm it only if you know it."
        static let notMine = "Not Mine"
        static let mineTitle = "May answer for you on <name>"
        static let mineText =
            "You confirmed it on <name>. It can answer the questions that only you can, turn “Never ask me” on, and add or change your tools and skills."
        static let mineEnd = "Not Mine Any More"
        static let mineEndText = "It stays in your mesh. You can confirm it again."
        static let kindAgent = WhoseWords.agent
        static let kindTerminal = WhoseWords.terminal
        static let kindDevice = "Phone or tablet"
        static let kindMachine = "Machine"
        static let adminListAdded = "<name> (added by <admin>)"
        static let adminMake = "Make Admin…"
        static let adminMakeTitle = "Make <name> an admin?"
        static let adminMakeText =
            "<name> can then approve, change and remove machines and devices, but not make another admin. Another admin can undo this later."
        static let adminMakeDevices = "Update PurePoint on your phones and tablets too, or they'll miss later changes."
        static let adminChecking = "Checking your other machines…"
        static let adminNeedsUpdate = "Update PurePoint on <names> first."
        static let adminNotThere = "<names> can't be reached. It has to be on and connected to become an admin."
        static let adminUnreachable =
            "<names> can't be reached. If PurePoint there is out of date, it will miss later changes, including removals, until you update it."
        static let adminCheckAgain = "Check Again"
        static let adminAnyway = "Make Admin Anyway"
        static let adminWorking = "Making It an Admin…"
        static let adminMakeDone = "<name> is now an admin. Machines that are off find out when they are back on."
        static let adminOnly = "Only <admins> can make another machine an admin. Open this page there."
        static let adminHow = "To make <here> an admin, open its page on <admins> and choose Make Admin."
        static let adminStop = "Stop Being an Admin…"
        static let adminStopTitle = "Stop <here> being an admin?"
        static let adminStopText =
            "It stays in the mesh and keeps its access, but can no longer approve, change or remove machines and devices. It can be made an admin again on <admins>."
        static let adminStopConfirm = "Stop Being an Admin"
        static let adminRemove = "Remove as Admin…"
        static let adminRemoveTitle = "Remove <name> as an admin?"
        static let adminRemoveConfirm = "Remove as Admin"
        static let adminStopDone = "<name> is no longer an admin. It is still in the mesh."
        static let adminApprove = "Also make <name> an admin"
        static let adminApproveText = "It can then approve, change and remove machines and devices."
        static let adminApproveElsewhere = "To make it an admin too, open its page on <admins> once it has joined."
        static let adminApproveUpdate = "To make it an admin, first update PurePoint on it, then use a new code."
        static let adminApproveAnyway = "Approve and Make Admin Anyway"
        static let adminApproveFailed = "<name> joined, but isn't an admin yet: <reason> Try again from its page."
        static let approveWorking = "Approving…"
        static let joinNeedsUpdate = "It runs an older PurePoint. Update PurePoint on it, then use a new code."
        static let adminWaiting =
            "<this> can't approve joins yet. It is waiting for a key from <admins>, and gets it by itself."
        static let adminWaitingShort = "Approve it on <admins>. <this> is still waiting for its key."
        static let machineNeedsUpdate =
            "<name> runs an older PurePoint. It misses changes to the mesh, including removals, until you update it."
        static let machineNeedsUpdateFirst = "Needs an update before you can add an admin."
        static let updateNotAllowed = "<this> isn't allowed to update <name>."
        static let settleTitle = "Settle with the recovery key"
        static let settleText =
            "Enter the mesh's recovery key. It was shown once, on the machine where the mesh was made. The mesh keeps what <here> has now."
        static let settleMakesAdmin = "<this> becomes an admin."
        static let settleConfirm = "Settle"
        static let settleDone = "The conflict is settled. Machines that are off find out when they are back on."
        static let settleStays =
            "<name> was removed on the other side but stays here. Remove it again if it shouldn't be in the mesh."
        static let recoveryWorking = "Checking…"
        static let recoverOpen = "Use the recovery key…"
        static let recoverTitle = "Make <here> an admin with the recovery key"
        static let recoverTitleAdded = "Use the recovery key on <here>"
        static let keepTitle = "Who stays an admin"
        static let keepText = "Untick a machine to stop it being an admin. It stays in the mesh."
        static let keepHere = "You enter the key here"
        static let keepFounding = "Can only be removed with the recovery key"
        static let keepAdded = "Added by <admin>"
        static let keepNew = "wasn't in the list before"
        static let keepOther = "<here> doesn't know it: if you untick it, it leaves the mesh"
        static let keepRemovedThere = "<name> was removed on the other side. If you don't keep it, it leaves the mesh."
        static let keepRemovedHere =
            "This machine was removed on the other side. Keep it, or use the recovery key on another admin."
        static let recoveryKeyTitle = "Save your recovery key"
        static let recoveryKeyWhy =
            "You need this key to remove <here> from the mesh if it is lost or stolen, or to manage the mesh when no admin machine is left. PurePoint shows it once and doesn't keep it. Write it down, or put it in a password manager."
        static let waitingTitle = "Waiting for an admin to approve <here>"
        static let waitingCancel = "Cancel Request"
        static let joinWorking = "Contacting the other machine…"
        static let joinArrived = "<name> wants to join. Compare the characters it shows, then approve it."
        static let joinApproveHere = "Approve it here when it asks to join."
        static let joinApproveElsewhere = "Approve it on <admins> when it asks to join."
        static let deviceAccessTitle = "What this device can do"
        static let memberID = "Member ID"
        static let devicesEmpty = "Add your phone to watch and steer agents when you're away."
        static let replaceCustomTitle = "Replace custom access?"
        static let replaceCustomText = "It gets the same access on each of its machines. Any project or date limits are lost."
        static let replaceCustomConfirm = "Replace"
        static let recoveryKeyAgain = "You haven't confirmed saving this key. PurePoint can't show it again after you do, or after it quits."
        static let needsUpdate = "Update PurePoint on that machine."
        static let leaveTitle = "Leave the mesh on <here>?"
        static let leaveText =
            "<this> stops reaching the other machines, and your phones stop reaching it. Its own agents and projects stay. Coming back takes a new code."
        static let leaveHub =
            "It is the mesh's hub. Machines and phones that meet through it lose touch until another machine is the hub."
        static let leaveOnlyAdmin =
            "It is the mesh's only admin. Without the recovery key, nobody can approve, change or remove anything in the mesh after this."
        static let leaveAlone =
            "No other machine is in it, so the mesh ends here and its recovery key no longer works. Your phones stop reaching <here>. Its own agents and projects stay."
        static let leaveConfirm = "Leave"
        static let accessKept = "<name> still has <access> on <where>."
        static let accessMaybeKept = "<name> may still have <access> on <where>."
        static let accessGone = "<name> has no access now."
        static let accessLevel = "<level> access"
        static let accessCustom = "custom access (<can>)"
        static let accessEverywhere = "every machine"
        static let accessNotRemoved = "The old access could not be removed."
        static let accessChanged = "The access changed on another machine at the same time. Try again."
        static let identityStep =
            "If PurePoint was set up again on <name>, remove it from the mesh and add it with a new code."
        static let expiredDateStep = "Check that the date is right on both machines."
        static let expiredAddStep = "If it is, leave the mesh on the machine whose certificate expired, then add it again with a new code."
        static let revokedStep = "Leave the mesh on the removed machine, then add it again with a new code."
        static let quitTitle = "Quit without saving the recovery key?"
        static let quitText =
            "PurePoint doesn't keep it and can't show it again. Without it, nobody can manage your machines and devices if you lose <here>."
        static let quitCancel = "Go Back"
        static let quitConfirm = "Quit Anyway"
        static let firstTitle = "Use PurePoint from your other machines and your phone"
        static let firstText =
            "Connect your Macs, PCs and servers so you can run agents on any of them from here, and add your phone to watch and steer agents when you're away."
        static let firstMachineTitle = "Add a machine"
        static let firstMachineText =
            "Another Mac, PC or Linux server. Install PurePoint there, then give it a code from <here>."
        static let firstDeviceTitle = "Add a phone or tablet"
        static let firstDeviceText = "Install the PurePoint app there, then scan the code <here> shows."
        static let firstJoinTitle = "Join a mesh"
        static let firstJoinText = "PurePoint already runs on your other machines? Paste a code from one of them."
        static let createElsewhere = "If PurePoint is already set up on another machine, join that one instead."
        static let joinSheetText =
            "On a machine already in the mesh, open Settings › Machines & devices, choose Add a machine and copy its code. Paste it here."
        static let joinSheetAccess = "Once <here> is approved, it can use every machine in the mesh, and they can use it."
        static let joinSheetOldKey =
            "If you made a mesh on <here> alone before, its recovery key no longer works. The mesh you join has its own."
        static let waitingText =
            "On an admin machine, open Settings › Machines & devices and approve <here>. Check that it shows the same characters."
        static let waitingKeeps =
            "<this> joins by itself once it is approved, even if you close this page. The request waits until <time>."
        static let joinRefusedTitle = "<this> didn't join"
        static let joinExpiredTitle = "The request ran out of time"
        static let joinEndedText = "Get a new code from a machine in the mesh, then try again."
        static let pendingShows = "It shows <fingerprint>"
        static let machineCanDo =
            "<name> can see and run agents on every machine in the mesh, and manage their projects, files and worktrees, as if you were sitting at them. Every machine in the mesh can."
        static let customText =
            "It may be different on each machine, or limited to a project or a date. Choosing a level above replaces it."
        static let reachableNone =
            "No address yet. Other machines reach <here> directly once it is on a network or Tailscale."
        static let reachableHub = "Until then they go through the hub."
        static let hubText =
            "A hub is one machine that is always on, where the others and your phones meet when they can't reach each other directly."
        static let hubLinked = "<this> is connected to it"
        static let hubNotLinked = "<this> isn't connected to it"
        static let adminsText = "Admins approve what joins, and change or remove it."
        static let adminsHere =
            "<this> already has full access. An admin can also add and remove devices, and change access."
        static let recoveryKeyText = "Only needed if a machine that can make admins is lost or stolen."
        static let recoveryKeyNote = "If you lose the key and all of those machines, nobody can make a new admin."
        static let leaveNote = "<this> and the others stop reaching each other."
        static let daemonWaiting = "Waiting for PurePoint's daemon on <here>…"
        static let policyNewer = "Version <version> · newer than <here>'s"
        static let daemonSilent = "This machine's PurePoint daemon didn't answer."
        static let answerUnread = "PurePoint couldn't read the daemon's answer."
        static let maybeDone = "It may have gone through all the same. Check before you try again."
        static let helpView = "See agents, terminals, chats and files."
        static let helpControl = "Also type, send prompts, and start and stop agents."
        static let helpManage =
            "Also open a terminal anywhere on the machine, change files, projects and worktrees, and get notifications."

        /// `words` on this machine: `<this>` starts a sentence, `<here>` is inside one.
        static func text(
            _ words: String, hub: String = "", name: String = "", version: String = "", fingerprint: String = "",
            time: String = "", admins: String = "", admin: String = "", names: String = "", reason: String = ""
        ) -> String {
            words.replacingOccurrences(of: "<this>", with: thisMachine)
                .replacingOccurrences(of: "<here>", with: "t\(thisMachine.dropFirst())")
                .replacingOccurrences(of: "<version>", with: version)
                .replacingOccurrences(of: "<fingerprint>", with: fingerprint)
                .replacingOccurrences(of: "<time>", with: time)
                .replacingOccurrences(of: "<admins>", with: admins).replacingOccurrences(of: "<admin>", with: admin)
                .replacingOccurrences(of: "<names>", with: names).replacingOccurrences(of: "<reason>", with: reason)
                .replacingOccurrences(of: "<hub>", with: hub).replacingOccurrences(of: "<name>", with: name)
        }

        /// What confirming a member lets it do, and when not to.
        static func confirmMeans(isDevice: Bool) -> String {
            ([confirmMeans] + (isDevice ? [] : [confirmCovers]) + [confirmCareful]).joined(separator: " ")
        }

        /// What making this machine the hub does, and which hub it replaces.
        static func makeHub(replacing hub: String?) -> String {
            ([hubMakeText] + (hub == nil ? [] : [hubMakeReplaces])).map { text($0, hub: hub ?? "") }.joined(separator: " ")
        }

        /// What leaving does here: more when it is the hub, or the only admin; alone, the mesh ends.
        static func leave(isHub: Bool, isOnlyAdmin: Bool, isAlone: Bool) -> String {
            if isAlone { return text(leaveAlone) }
            return ([leaveText] + (isHub ? [leaveHub] : []) + (isOnlyAdmin ? [leaveOnlyAdmin] : []))
                .map { text($0) }.joined(separator: "\n\n")
        }
    }

    // MARK: - Machines

    /// The status dot and pill: working, needs attention, failed, or simply not connected.
    enum Tone: String, Sendable { case ok, warn, error, off }

    struct Status: Equatable, Sendable {
        let label: String
        let tone: Tone
    }

    /// A machine's status in a word or two; `disconnected` when the person disconnected it here.
    static func status(_ row: MeshDeviceCatalog.ComputerRow, disconnected: Bool) -> Status {
        if disconnected { return Status(label: "Disconnected", tone: .off) }
        return switch row.state {
        case nil: Status(label: "Checking…", tone: .off)
        case .current?: Status(label: thisMachine, tone: .ok)
        case .ok?:
            row.missesChanges ? Status(label: "Needs an update", tone: .warn) : Status(label: "Connected", tone: .ok)
        case .unreachable?, .timeout?: Status(label: "Can't reach", tone: .error)
        case .notListed?: Status(label: "Getting ready", tone: .warn)
        case .notGranted?: Status(label: "Not allowed", tone: .warn)
        case .version?: Status(label: "Needs an update", tone: .warn)
        case .identity?: Status(label: "Wrong identity", tone: .error)
        case .expired?: Status(label: "Certificate expired", tone: .error)
        case .revoked?: Status(label: "Removed", tone: .off)
        case .error?: Status(label: "Problem", tone: .error)
        }
    }

    /// The list's line under a machine's name: "Connected · 10 ms", "Can't reach · last seen 5 h ago".
    static func line(_ row: MeshDeviceCatalog.ComputerRow, disconnected: Bool, now: Date) -> String {
        let label = status(row, disconnected: disconnected).label
        if disconnected { return label }
        if row.state == .ok {
            if row.route == .hub { return label + " · through the hub" }
            return row.rttMs.map { "\(label) · \($0) ms" } ?? label
        }
        guard row.offline, let seen = row.lastSeen else { return label }
        return label + " · last seen " + MeshDeviceText.ago(seen, now: now)
    }

    /// Why a machine isn't working and what to do about it.
    struct Help: Equatable, Sendable {
        let title: String
        let text: String
        var steps: [String] = []
    }

    /// Nil while the machine works or hasn't been checked yet.
    static func help(_ row: MeshDeviceCatalog.ComputerRow) -> Help? {
        switch row.state {
        case nil, .ok?, .current?:
            return nil
        case .unreachable?, .timeout?:
            return Help(
                title: "PurePoint couldn't reach \(row.name).", text: "It's most likely asleep or off.",
                steps: [
                    "Wake it, or open PurePoint on it.",
                    "If it's on, check that it's connected to Tailscale or your network.",
                ])
        default:
            return Help(
                title: (MeshDeviceText.state(row) ?? "Something went wrong") + ".",
                text: MeshDeviceText.problem(row) ?? "", steps: steps(row))
        }
    }

    /// What to do about a machine that answered and refused.
    private static func steps(_ row: MeshDeviceCatalog.ComputerRow) -> [String] {
        switch row.state {
        case .version?: [Words.needsUpdate]
        case .identity?: [Words.text(Words.identityStep, name: row.name)]
        case .expired?: [Words.expiredDateStep, Words.expiredAddStep]
        case .revoked?: [Words.revokedStep]
        default: []
        }
    }

    // MARK: - What this machine may do with another

    enum Action: Sendable { case rename, wake, restart, update, remove }

    /// The actions offered on `row`: an admin has every one, others those `grants` allows by op.
    /// Waking is for a machine that doesn't answer; one that refuses is on, and takes no request.
    static func actions(
        _ row: MeshDeviceCatalog.ComputerRow, isAdmin: Bool, grants: (String) -> Bool
    ) -> Set<Action> {
        var actions: Set<Action> = isAdmin ? [.rename, .remove] : []
        func offer(_ action: Action, _ op: String) { if isAdmin || grants(op) { actions.insert(action) } }
        if row.state == .unreachable || row.state == .timeout {
            offer(.wake, "wake")
        } else if !row.offline {
            offer(.restart, "daemon_restart")
            offer(.update, "daemon_update")
        }
        return actions
    }

    /// One address PurePoint dialled, and how it went.
    struct Dialled: Equatable, Sendable {
        let address: String
        let result: String
        let ok: Bool
    }

    /// The address in use first, then each one that was skipped and why.
    static func dialled(_ row: MeshDeviceCatalog.ComputerRow) -> [Dialled] {
        var used: [Dialled] = []
        if row.state == .ok, let address = row.address {
            used.append(Dialled(address: address, result: row.rttMs.map { "direct · \($0) ms" } ?? "direct", ok: true))
        }
        return used + row.tried.map {
            Dialled(
                address: $0.candidate,
                result: ($0.route == .hub ? "through the hub · " : "") + MeshDeviceText.skipped($0.skipped), ok: false)
        }
    }

    /// Whether `version` is an older release than `mine`; false when either can't be read.
    static func isOlder(_ version: String?, than mine: String) -> Bool {
        func parse(_ text: String) -> [Int]? {
            let digits = text.hasPrefix("v") ? text.dropFirst() : text[...]
            let parts = digits.split(separator: ".", maxSplits: 2, omittingEmptySubsequences: false)
            guard parts.count == 3 else { return nil }
            let numbers = parts.compactMap { Int($0.prefix { ("0"..."9").contains($0) }) }
            return numbers.count == 3 ? numbers : nil
        }
        guard let theirs = version.flatMap(parse), let ours = parse(mine) else { return false }
        return theirs.lexicographicallyPrecedes(ours)
    }

    /// Why Update… is missing for `name`, which runs `version`; nil unless that is older than `mine` and
    /// this machine isn't `allowed` to update it (nil: not known).
    static func updateNotAllowed(name: String, version: String?, mine: String, allowed: Bool?) -> String? {
        guard allowed == false, isOlder(version, than: mine) else { return nil }
        return Words.text(Words.updateNotAllowed, name: name)
    }

    /// "Version 8 · up to date", against the policy version this machine holds.
    static func policy(_ version: Int, mine: Int) -> String {
        if version == mine { return "Version \(version) · up to date" }
        return version < mine
            ? "Version \(version) · version \(mine) is on its way" : Words.text(Words.policyNewer, version: "\(version)")
    }

    /// The network an `address:port` is on, for the addresses this machine listens on and the one a
    /// machine is reached at.
    static func network(of address: String) -> String {
        var host = address
        if let end = host.lastIndex(of: "]") {
            host = String(host[..<end].dropFirst())
        } else if host.filter({ $0 == ":" }).count == 1, let colon = host.firstIndex(of: ":") {
            host = String(host[..<colon])
        }
        if host == "0.0.0.0" || host == "::" { return "Every network" }
        return switch MeshAddressRule.hostClass(host) {
        case .tailnet?: "Tailscale"
        case .privateNetwork?, .local?: "Local network"
        case .loopback?: "This machine only"
        case nil: "Address"
        }
    }

    /// The page's subtitle: "4 machines · 1 phone or tablet".
    static func count(machines: Int, devices: Int) -> String {
        let machines = "\(machines) \(machines == 1 ? "machine" : "machines")"
        guard devices > 0 else { return machines }
        return machines + " · \(devices) \(devices == 1 ? "phone or tablet" : "phones and tablets")"
    }

    // MARK: - A phone's or tablet's access

    /// Every machine, as a grant's target.
    static let everyMachine = "*computers"
    /// Every phone and tablet, as a grant's source.
    private static let everyDevice = "*devices"

    enum Level: Equatable, Sendable {
        case none
        case preset(MeshGrants.Preset)
        /// None of the presets, or not the same on each machine.
        case custom

        var words: String {
            switch self {
            case .none: "No access"
            case .preset(.view): "Can view"
            case .preset(.control): "Can control"
            case .preset(.manage): "Full access"
            case .custom: "Custom access"
            }
        }
    }

    struct Access: Equatable, Sendable {
        var level: Level = .none
        /// Every op its grants name on some machine, for Customize… to keep: ones another implies too.
        var ops: Set<String> = []
        /// `everyMachine`, or the machines it may use.
        var targets: [String] = []
    }

    /// What `member` can really do now, by all its grants together: its own, and every device's (every
    /// machine's, for a machine). Ended ones and ones that add nothing are left out.
    static func access(_ grants: [MeshGrants.Grant], member: String, now: Date) -> Access {
        struct Live {
            let to: String
            let ops: [String]
            let limited: Bool
        }
        let seconds = Int64(now.timeIntervalSince1970)
        let everyone = member.hasPrefix("m-") ? everyMachine : everyDevice
        let live = grants
            .filter { $0.from == member || $0.from == everyone }
            .filter { ($0.expiresAt ?? .max) > seconds }
            .map { Live(to: $0.to, ops: $0.effectiveOps, limited: $0.projects != nil || $0.expiresAt != nil) }
        /// What the grants with no limit allow on `to`, those on every machine included.
        func allowed(on to: String) -> Set<String> {
            MeshGrants.allowed(live.filter { !$0.limited && ($0.to == to || $0.to == everyMachine) }.flatMap(\.ops))
        }
        let everywhere = allowed(on: everyMachine)
        let kept = live.filter { grant in
            if grant.limited { return !MeshGrants.allowed(grant.ops).isSubset(of: allowed(on: grant.to)) }
            return grant.to == everyMachine ? !everywhere.isEmpty : !allowed(on: grant.to).isSubset(of: everywhere)
        }
        guard let first = kept.first else { return Access() }
        let same = allowed(on: first.to)
        let uniform = kept.allSatisfy { !$0.limited && allowed(on: $0.to) == same }
        let preset = MeshGrants.Preset.allCases.first { MeshGrants.allowed($0.ops) == same }
        var targets: [String] = []
        for grant in kept where !targets.contains(grant.to) { targets.append(grant.to) }
        return Access(
            level: uniform ? preset.map(Level.preset) ?? .custom : .custom,
            ops: Set(live.flatMap(\.ops)),
            targets: targets.contains(everyMachine) ? [everyMachine] : targets)
    }

    /// What an admin is for, and what this machine has already where it isn't one (`access`: its own).
    static func adminsNote(isAdmin: Bool, access: Access) -> String {
        let full = access.level == .preset(.manage) && access.targets.contains(everyMachine)
        return !isAdmin && full ? Words.text(Words.adminsHere) : Words.adminsText
    }

    /// The list's line under a device's name: "Can control · active now".
    static func line(_ access: Access, active: Bool) -> String {
        active ? access.level.words + " · active now" : access.level.words
    }

    struct Capability: Equatable, Sendable {
        let text: String
        let allowed: Bool
    }

    private static let capabilityOps: [(text: String, ops: [String])] = [
        ("See agents, terminals and chats", ["status", "attach", "conversation_subscribe"]),
        ("Read files and changes", ["fs_read", "diff"]),
        ("Type into terminals and send prompts", ["input", "conversation_send"]),
        ("Start, stop and rename agents", ["spawn", "kill", "rename"]),
        ("Watch and drive browsers", ["browser_attach", "browser"]),
        ("Watch and drive simulators", ["sim_attach", "sim"]),
        ("Get notifications", ["push_register"]),
        ("Change files and use git", ["fs_write", "git_exec"]),
        ("Create or delete worktrees", ["create_worktree", "delete_worktree"]),
        ("Add or remove projects", ["projects"]),
        ("Open a terminal anywhere on the machine", ["machine_home"]),
    ]

    /// What `ops` allow, in plain words: each allowed only when all of it is.
    static func capabilities(_ ops: Set<String>) -> [Capability] {
        capabilityOps.map { Capability(text: $0.text, allowed: ops.isSuperset(of: $0.ops)) }
    }

    /// What each preset means, where one is chosen.
    static func help(_ preset: MeshGrants.Preset) -> String {
        switch preset {
        case .view: Words.helpView
        case .control: Words.helpControl
        case .manage: Words.helpManage
        }
    }

    struct OpGroup: Equatable, Sendable {
        let name: String
        let ops: [String]
    }

    /// Customize…'s op list: each preset's own ops, the machine-wide ones, then any other it holds.
    static func customizeGroups(held: Set<String>) -> [OpGroup] {
        var seen: Set<String> = []
        func take(_ ops: [String]) -> [String] { ops.filter { seen.insert($0).inserted } }
        var groups = MeshGrants.Preset.allCases.map { OpGroup(name: $0.title, ops: take($0.ops)) }
        groups.append(OpGroup(name: "The machine itself", ops: take(["daemon_restart", "daemon_update", "wake"])))
        groups.append(OpGroup(name: "Other", ops: take(held.sorted())))
        return groups.filter { !$0.ops.isEmpty }
    }

    /// One signed change to a member's access.
    enum AccessChange: Equatable, Sendable {
        case add(MeshGrants.Grant)
        case remove(MeshGrants.Ungrant)
    }

    /// The changes that leave `member` with exactly `ops` on `targets`: the new grants first, so it is
    /// never cut off in between, then each other one of its own. Nothing to change signs nothing.
    static func changes(
        _ grants: [MeshGrants.Grant], member: String, ops: [String], targets: [String]
    ) -> [AccessChange] {
        let wanted = ops.isEmpty ? [] : targets.map { MeshGrants.Grant(from: member, to: $0, ops: ops) }
        func same(_ a: MeshGrants.Grant, _ b: MeshGrants.Grant) -> Bool {
            a.to == b.to && a.projects == b.projects && a.expiresAt == b.expiresAt && Set(a.ops) == Set(b.ops)
        }
        let held = grants.filter { $0.from == member }
        var stale: [MeshGrants.Grant] = []
        // One request for two equal grants: the daemon removes one at a time, and the caller reads
        // the roster again until none is left.
        for grant in held where !stale.contains(grant) && !wanted.contains(where: { same($0, grant) }) {
            stale.append(grant)
        }
        return wanted.filter { want in !held.contains { same($0, want) } }.map(AccessChange.add)
            + stale.map { .remove(MeshGrants.Ungrant(from: member, to: $0.to, exact: $0)) }
    }

    /// "Control on studio in p-…, until Dec 24, 2026".
    static func describe(_ grant: MeshGrants.MemberGrant) -> String {
        var text = "\(grant.label) on \(grant.ungrant.to == everyMachine ? "every machine" : grant.to)"
        if let projects = grant.projects { text += " in " + projects.joined(separator: ", ") }
        if let end = grant.expiresAt {
            text += ", until " + Date(timeIntervalSince1970: TimeInterval(end)).formatted(date: .abbreviated, time: .omitted)
        }
        return text
    }

    /// What a phone or tablet called `name` still has after changing it failed, then why. Not
    /// `certain` when the policy could not be read afterwards.
    static func accessKept(
        _ access: Access, name: String, names: [String: String], why: String, certain: Bool = true
    ) -> String {
        let what: String
        switch access.level {
        case .none: return Words.text(Words.accessGone, name: name) + " " + why
        case .preset(.manage): what = MeshGrants.Preset.manage.title
        case .preset(let preset): what = Words.accessLevel.replacingOccurrences(of: "<level>", with: preset.title)
        case .custom:
            let can = capabilities(access.ops).filter(\.allowed).map { $0.text.lowercased() }.joined(separator: "; ")
            what = Words.accessCustom.replacingOccurrences(
                of: can.isEmpty ? " (<can>)" : "<can>", with: can)
        }
        let place = access.targets.contains(everyMachine)
            ? Words.accessEverywhere : access.targets.map { names[$0] ?? $0 }.joined(separator: ", ")
        return (certain ? Words.accessKept : Words.accessMaybeKept)
            .replacingOccurrences(of: "<access>", with: what).replacingOccurrences(of: "<where>", with: place)
            .replacingOccurrences(of: "<name>", with: name) + " " + why
    }

    // MARK: - Joining

    /// The steps of adding a member. Outside a mesh it makes one, then shows its recovery key.
    enum AddStep: Equatable, Sendable { case create, saveKey(String), invite }

    /// An unsaved recovery key comes before everything else.
    static func addStep(unsavedKey: String?, inMesh: Bool) -> AddStep {
        if let unsavedKey { return .saveKey(unsavedKey) }
        return inMesh ? .invite : .create
    }

    /// The code in what was pasted: the bare code, or the whole `pu mesh join <code>` line.
    static func joinCode(from pasted: String) -> String {
        var words = pasted.split(whereSeparator: \.isWhitespace).map(String.init)
        if words.count > 3, words.prefix(3).map({ $0.lowercased() }) == ["pu", "mesh", "join"] { words.removeFirst(3) }
        return words.joined()
    }
}

#if os(iOS)
nonisolated extension MachinesPage {
    /// The iPad's own connection to a machine, which is all it knows of one.
    static func status(_ machine: Machine, _ state: MachineConnectionState) -> Status {
        switch state {
        case .connected(.running): Status(label: "Connected", tone: .ok)
        case .connected(.incompatible(let version)):
            Status(label: version > DaemonProtocol.version ? "Update this iPad" : "Needs an update", tone: .warn)
        case .connecting: Status(label: "Connecting…", tone: .off)
        case .waitingForNetwork: Status(label: "Waiting for a network", tone: .off)
        case .disconnected: Status(label: "Disconnected", tone: .off)
        case .offline(_, title: MeshMachineConnection.noSession, _):
            Status(label: MeshMachineConnection.noSession, tone: .error)
        case .offline(let detail, _, let code):
            status(row(machine, refusal: code, message: detail), disconnected: false)
        }
    }

    /// Why the machine isn't working from here, in a Mac's words; nil while it works or isn't connected.
    static func help(_ machine: Machine, _ state: MachineConnectionState) -> Help? {
        if case .connected(.incompatible(let version)) = state {
            if version > DaemonProtocol.version {
                return Help(
                    title: "\(machine.name) runs a newer PurePoint.",
                    text: "This iPad needs a newer PurePoint to work with it.", steps: ["Update PurePoint on this iPad."])
            }
            return help(row(machine, refusal: "PEER_VERSION", message: ""))
        }
        guard case .offline(let detail, let title, let code) = state else { return nil }
        // The iPad's own way into the mesh failed, which says nothing about the machine.
        if title == MeshMachineConnection.noSession {
            return Help(title: MeshMachineConnection.noSession + ".", text: detail)
        }
        let row = row(machine, refusal: code, message: detail)
        guard let help = help(row) else { return nil }
        // It answered, though the probe's words for a code no table has say it didn't.
        if let code, row.state == .error, MeshErrors.row(code) == nil {
            return Help(title: help.title, text: "\(machine.name) answered with an error this iPad doesn't know (\(code)).")
        }
        // The probe's message says whose certificate expired; the code alone doesn't.
        return row.state == .expired ? Help(title: help.title, text: detail, steps: help.steps) : help
    }

    /// The row a Mac would have for it: the daemon there names a refusal's state the same way
    /// (`pu_core::mesh::reach`). No code is no answer; an older daemon answers `PARSE_ERROR`.
    private static func row(_ machine: Machine, refusal code: String?, message: String) -> MeshDeviceCatalog.ComputerRow {
        let code = code == "PARSE_ERROR" ? "PEER_VERSION" : code
        let state: MeshDeviceCatalog.State = switch code {
        case nil, "PEER_UNREACHABLE"?, "ANSWER_LOST"?: .unreachable
        case "not_granted"?: .notGranted
        case "REVOKED"?: .revoked
        case "PEER_IDENTITY"?: .identity
        case "PEER_VERSION"?: .version
        case "CERT_EXPIRED"?: .expired
        case "NOT_IN_ROSTER"?: .notListed
        default: .error
        }
        return MeshDeviceCatalog.ComputerRow(
            id: machine.meshMemberId, memberId: machine.meshMemberId, name: machine.name, source: .mesh, admin: false,
            certNotAfter: nil, state: state, error: code.map { .init(code: $0, message: message) })
    }
}
#endif
