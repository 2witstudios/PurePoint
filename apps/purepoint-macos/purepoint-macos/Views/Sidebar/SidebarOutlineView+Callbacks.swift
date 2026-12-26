import SwiftUI

// The sidebar controller's callbacks, shared by the Mac `NSViewControllerRepresentable` and its
// iPad `UIViewControllerRepresentable` twin, so a row action does the same thing on both.

extension SidebarOutlineView {
    @MainActor
    static func wireCallbacks(
        _ vc: SidebarOutlineViewController, selection: Binding<SidebarSelection?>, appState: AppState,
        registry: WorkspaceRegistry, viewCache: TerminalViewCache, settingsState: SettingsState
    ) {
        vc.onSelectionChanged = { newSelection in
            // Selection and what it activates change together: one ContentView body pass.
            selection.wrappedValue = newSelection
            appState.applySidebarSelection(newSelection)
            // Also for the row already selected: it is what the page covers.
            if newSelection != nil { appState.closeLibrary() }
        }

        #if os(macOS)
        vc.filesRoot = { [registry] workspaceId in
            appState.fileRoot(forWorkspace: workspaceId, registry: registry)
        }
        // Resting the pointer on a workspace row prewarms its terminals (PERF-NAV-2).
        vc.onPrewarmAgents = { agentIds in
            viewCache.prewarm(agentIds: agentIds)
        }
        vc.onShowMachinePalette = { machine in
            MachineHomeLauncher.show(machine: machine, appState: appState, settings: settingsState)
        }
        vc.meshRoster = { appState.meshRoster }
        vc.isChangingMesh = { appState.sidebarMachines.working }
        vc.onRenameMachine = { member in
            appState.sidebarMachines.sheet = .rename(member: member)
        }
        vc.onRemoveMachine = { member in
            appState.sidebarMachines.confirmRemoval(
                of: member, name: appState.meshRoster.name(of: member), appState: appState)
        }
        #endif
        let definitions = appState.definitionsState
        vc.onShowCommandPalette = { project, sel, includeSwarms in
            if project.isMachineHome {
                #if os(macOS)
                let machine = appState.machine(for: project)
                if !project.isRemote || machine != nil {
                    MachineHomeLauncher.show(machine: machine, appState: appState, settings: settingsState)
                }
                #endif
                return
            }
            let destination = project.worktreePaletteDestination(selection: sel)
            let window = NSApp.keyWindow
            CommandPalettePanel.requestOpen {
                await definitions.loadAll(projectRoots: appState.libraryProjectRoots)
                let items = CommandPaletteItem.buildItems(
                    builtInVariants: AgentVariant.variantsWithWorktree,
                    agents: definitions.agents,
                    swarms: includeSwarms ? definitions.swarms : [],
                    preferredOrder: settingsState.commandPaletteOrder,
                    worktreeSubtitle: destination.subtitle,
                    childWorktreeSubtitle: destination.childSubtitle
                )

                let location = appState.spawnLocationChoice(for: project)
                CommandPalettePanel.show(
                    relativeTo: window, items: items, location: location,
                    roles: { appState.roles(from: project, at: $0) }
                ) { result in
                    appState.handlePaletteResult(
                        result, from: project, at: location, selection: sel,
                        parentWorktreeId: destination.parentId, definitions: definitions)
                }
            }
        }

        // Closing the row closes everything in it — agent tabs (killed via the registry's
        // onCloseAgent) and file tabs alike — so a workspace of only files can be closed too.
        vc.onKillWorkspace = { [registry] _, workspaceId in
            registry.closeWorkspace(workspaceId)
        }

        vc.onKillWorktreeAgents = { [viewCache] project, worktreeId in
            for agent in project.allAgents where project.worktreeId(forAgentId: agent.id) == worktreeId {
                viewCache.remove(agentId: agent.id)
            }
            project.killWorktreeAgents(worktreeId)
        }

        vc.onRenameAgent = { project, agentId, newName in
            project.renameAgent(agentId, to: newName)
        }

        vc.onDeleteWorktree = { [viewCache] project, worktreeId, localOnly in
            for agent in project.allAgents where project.worktreeId(forAgentId: agent.id) == worktreeId {
                viewCache.remove(agentId: agent.id)
            }
            project.deleteWorktree(worktreeId, localOnly: localOnly)
        }

        vc.onKillAllProjectAgents = { [viewCache] project in
            for agent in project.allAgents {
                viewCache.remove(agentId: agent.id)
            }
            project.killAllAgents()
        }

        let dropTerminalViews = { [viewCache] (project: ProjectState) in
            for agent in project.allAgents {
                viewCache.remove(agentId: agent.id)
            }
        }

        // Hiding is this device's choice: the project and its agents stay on the machine.
        vc.onHideProject = { project in
            dropTerminalViews(project)
            appState.closeProject(project.projectId)
        }

        // The machine's daemon forgets the project, so it leaves every device's sidebar. Its
        // files, including .pu/, stay: adding the folder again brings the project back.
        vc.onRemoveProject = { project in
            Task { @MainActor in
                do {
                    try await appState.removeProject(project)
                } catch {
                    let message = "Could not remove \(project.projectName): \(error.localizedDescription)"
                    if project.isRemote, let machine = appState.machine(for: project) {
                        machine.actionError = message
                    } else if AppState.isUserFacing(error) {
                        appState.showError(message)
                    } else {
                        // The project is still listed, which shows the removal did not happen.
                        appState.reportBackground(error, context: "removing \(project.projectRoot)")
                    }
                    return
                }
                guard appState.projectState(forRoot: project.projectId) == nil else { return }
                dropTerminalViews(project)
            }
        }


    }
}
