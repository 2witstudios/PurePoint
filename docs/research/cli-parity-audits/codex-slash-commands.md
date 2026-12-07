# Codex 0.173.0 TUI slash-command inventory (CX-I)

Source: github.com/openai/codex at tag `rust-v0.173.0`. Paths are relative to `codex-rs/`. Key strings were checked with `strings` against the installed `codex-cli 0.173.0` binary. See [codex-captures.md](codex-captures.md) §10 for what PurePoint exposes for each command.


Enum: `tui/src/slash_command.rs:12-91` (`SlashCommand`, strum `kebab-case`; enum order = popup order).
- descriptions: `:95-166`
- inline args: `supports_inline_args` `:175-204`
- available during task: `available_during_task` `:256-322`
- side-conversation allowed: `:207-225`
- `requires_dispatch_validation` (Fork, Review) `:229-231`
- usable when no writable thread: `:234-253`
- visibility (platform/debug): `is_visible` `:324-332`
  - Copy hidden on android; App only macOS/Windows; Rollout + TestApproval only `cfg!(debug_assertions)`.
- Feature gating: `tui/src/bottom_pane/slash_commands.rs:57-88` (`BuiltinCommandFlags` / `builtins_for_input`):
  ElevateSandbox needs `allow_elevate_sandbox` (Windows only, RestrictedToken level + local host,
  `tui/src/chatwidget/slash_dispatch.rs:1288-1300`; always false off Windows); Plan needs
  `collaboration_modes_enabled` (hard-coded `true`, `tui/src/chatwidget/settings.rs:462-464`);
  Apps needs connectors; Plugins needs plugins flag; Usage needs token-activity (ChatGPT backend auth,
  `constructor.rs:363`); Goal needs `Feature::Goals`; Worktree needs worktrees; Voice needs voice flag;
  Daybreak needs a daybreak description (Feature::CliDaybreak + catalog).
- Dispatch: `tui/src/chatwidget/slash_dispatch.rs` — bare `dispatch_command_from_source` `:174-664`,
  inline-arg `dispatch_prepared_command_with_args` `:~790-1180`. Blocked-while-running message:
  `"'/{cmd}' is disabled while a task is in progress."` (`:189-193`).
- Dynamic **service-tier commands** (this is where `/fast` comes from — it is NOT an enum variant):
  `SlashCommandItem::ServiceTier` `slash_commands.rs:13-24`, inserted right after `/model`
  (`:96-105`), always available during task (`:48-53`), no inline args, not in side conversations.
  Built from the model catalog's `service_tiers` (`name.to_lowercase()`), filtered by
  `features.service_tier_enabled` — `tui/src/chatwidget/service_tiers.rs:84-112`.

Legend: Task = available while a task runs; Args = supports inline args.
Class: AS = app-server request; TS = thread-settings (`thread/settings/update`, also sent as
turn/start overrides when the client owns settings); LOCAL = TUI-only.

| # | Command (aliases) | Description | Task | Args | Gating | Action / mapping | Class |
|---|---|---|---|---|---|---|---|
| 1 | `/model` | choose what model and reasoning effort to use | yes | yes | – | model popup (`open_model_popup`, `:376-379`); args → `handle_model_command_args` (`:815-818`). Applies via `AppCommand::OverrideTurnContext{model,effort}` → `thread/settings/update` (`tui/src/app/thread_settings.rs:157-195`); `turn/start.model/effort` when client owns settings (`app_server_session.rs:1980-1996`). Model list via `model/list`. | TS |
| – | `/fast` (and any other catalog tier, e.g. `/flex`, `/ultrafast`) | catalog tier description | yes | no | catalog tier present + `Feature::FastMode` (ultrafast: `UltrafastMode`; flex always) `features/src/lib.rs:686-692` | `toggle_service_tier_from_ui` (`service_tiers.rs:55-75`): if current tier == this id → `"default"`, else tier id; sends `override_turn_context(service_tier=Some(..))` → `thread/settings/update.serviceTier`, persists via `PersistServiceTierSelection`. Server-owned (cloud) threads: `ToggleCloudServiceTier`. | TS |
| 2 | `/presets` | run or save reusable prompts and slash commands | yes | no | – | quick-dial menu (`:380-382`) | LOCAL |
| 3 | `/daybreak` | turn Daybreak on or off | yes | no | Feature::CliDaybreak + account/catalog eligibility | `PersistDaybreakSelection{enabled:!current}` (`:209-241`) | config/TS |
| 4 | `/ide` | include current selection, open files, and other context from your IDE | yes | yes | – | `handle_ide_command[_args]` (`:577-579`,`:874-876`) | LOCAL (adds context to next turn) |
| 5 | `/permissions` | choose what Codex is allowed to do | yes | yes (profile id) | – | `OpenPermissionsPopup` (`:416-421`); args → `select_permission_profile` (`:837`). Applies via OverrideTurnContext → `thread/settings/update.permissions/approvalPolicy/approvalsReviewer`; list via `permissionProfile/list`. (No `/approvals` command exists.) | TS |
| 6 | `/keymap` | remap TUI shortcuts | no | yes (`debug`) | – | keymap picker (`:425-427`,`:930-946`) | LOCAL (config write) |
| 7 | `/vim` | toggle Vim mode for the composer | no | no | – | `toggle_vim_mode_and_notify` | LOCAL |
| 8 | `/setup-default-sandbox` (ElevateSandbox) | set up elevated agent sandbox | no | no | Windows only + RestrictedToken | `BeginWindowsSandboxElevatedSetup` (`:428-475`) → `windowsSandbox/setupStart` | AS |
| 9 | `/experimental` | toggle experimental features | no | no | – | popup; `experimentalFeature/list` + `config/batchWrite` | AS (config) |
| 10 | `/approve` (AutoReview) | approve one retry of a recent auto-review denial | yes | no | – | `open_auto_review_denials_popup` → `thread/approveGuardianDeniedAction` | AS |
| 11 | `/memories` | configure memory use and generation | no | no | – | popup → `thread/memoryMode/set`, `memory/reset` | AS |
| 12 | `/skills` | use skills to improve how Codex performs specific tasks | yes | no | – | skills menu → `skills/list`, `skills/config/write` | AS |
| 13 | `/import` | import setup, this project, and recent chats from Claude Code | no | no | – | `OpenExternalAgentConfigMigration` → `externalAgentConfig/detect` / `import` | AS |
| 14 | `/hooks` | view and manage lifecycle hooks | yes | no | – | `add_hooks_output` (`hooks/list`) | AS |
| 15 | `/review` | review my current changes and find issues | **no** | yes | dispatch-validated | popup (`open_review_popup`); args → `AppCommand::review(ReviewTarget::Custom{instructions: args})` (`:1156-1160`) → `review/start` | AS |
| 16 | `/rename` | rename the current thread | yes | yes | – | no args → rename prompt; args → `set_thread_name` (`:958-969`) → `AppCommand::SetThreadName` → `thread/name/set` | AS |
| 17 | `/new` | start a new chat during a conversation | no | yes (name) | – | session-checkout picker (`ManagedWorktreeMode::New`) → `NewSession` → `thread/start` (+ `thread/name/set` if named) | AS |
| 18 | `/archive` | archive this session | yes | no | – | confirm → `ArchiveCurrentThread` → `thread/archive` | AS |
| 19 | `/delete` | permanently delete this session | no | no | – | confirm → `DeleteCurrentThread` → `thread/delete` | AS |
| 20 | `/resume` | resume a saved chat | yes* | yes (id/name) | *blocked if a turn is pending/running (`:164-166`) | `OpenResumePicker` (`thread/list`) → `thread/resume`; args → `ResumeSessionByIdOrName` | AS |
| 21 | `/fork` | fork the current chat | no | yes (name) | dispatch-validated | checkout picker (`ManagedWorktreeMode::Fork`) → `ForkCurrentSession` → `thread/fork` | AS |
| 22 | `/worktree` | start or continue a conversation in a new worktree | no | no | worktrees flag | managed worktree picker | LOCAL+AS (`thread/start`/`fork` in new cwd) |
| 23 | `/app` | continue this session in the Desktop app | yes | no | macOS/Windows only | `OpenDesktopThread` (deeplink) | LOCAL |
| 24 | `/init` | create an AGENTS.md file with instructions for Codex | no | no | – | `submit_user_message(include_str!("../../assets/prompt_for_init_command.md"))` (`:332-335`) → plain `turn/start`. Prompt starts "Generate a file named AGENTS.md that serves as a contributor guide for this repository." | AS (turn/start) |
| 25 | `/compact` | summarize conversation to prevent hitting the context limit | no | no | – | `app_event_tx.compact()` → `AppCommand::Compact` → `thread/compact/start` (`:336-354`; `app/thread_routing.rs:875-878`; `app_server_session.rs:2239`) | AS |
| 26 | `/config` | configure Codex preferences | no | no | – | config panel (config/read, config/batchWrite) | LOCAL/config |
| 27 | `/recap` | summarize the current conversation now | no | no | – | `GenerateRecap` → `app/recap.rs`: ephemeral `thread/start` + structured `turn/start` with `outputSchema` (`temporary_structured_request.rs`) | AS (side request) |
| 28 | `/plan` | switch to Plan mode | no | yes | collaboration modes (always on) | `apply_plan_slash_command` (`:88-106`) sets Plan mask → `thread/settings/update.collaborationMode`; with args also submits the text as a Plan-mode turn (`:987-1031`) | TS (+turn/start) |
| 29 | `/voice` | start or stop voice; use /voice settings to choose a voice | yes | yes (`settings|mute|stop`) | voice flag | `thread/realtime/start|stop` | AS |
| 30 | `/goal` (also `/goo…al`) | set or view the goal for a long-running task | yes | yes (`clear|edit|pause|resume|<objective>`) | Feature::Goals | `thread/goal/set|get|clear` (`:1032-1137`) | AS |
| 31 | `/agents` | open the agent command center | yes | no | – | `OpenAgentsOverview` | LOCAL (+thread/list/loaded) |
| 32 | `/side` | start a side conversation | yes | yes | – | `StartSide` → `fork_side_thread` → `thread/fork` (ephemeral) | AS |
| 33 | `/btw` | start a side conversation | yes | yes | – | same as /side | AS |
| 34 | `/copy` | copy the last response or part of it | yes | no | not android | copy picker | LOCAL |
| 35 | `/export` | export the conversation as markdown | no | yes (path) | – | export popup / `ExportTranscript{File(path)}` | LOCAL |
| 36 | `/raw` | toggle raw scrollback mode for copy-friendly terminal selection | yes | yes (`on|off`) | – | local toggle | LOCAL |
| 37 | `/tui` | choose the TUI mode for the next launch | no | no | – | picker | LOCAL |
| 38 | `/diff` | show git diff (including untracked files) | yes | no | – | `get_git_diff` via workspace command runner → `DiffResult` (`:502-526`) | LOCAL (runs git; no turn/diff) |
| 39 | `/mention` | mention a file | yes | no | – | `insert_str("@")` (`:527-529`) | LOCAL |
| 40 | `/status` | show current session configuration and token usage | yes | no | – | `add_status_output`, optionally `RefreshRateLimits` → `account/rateLimits/read` (`:545-559`) | LOCAL + AS |
| 41 | `/daemon` | Manage the local background server | yes | no | – | `OpenDaemonMenu` | LOCAL |
| 42 | `/rc` (`/remote`) | manage remote control for the local background server | yes | yes (rejected w/ hint) | – | `remoteControl/*` | AS |
| 43 | `/warnings` | view retained warnings and diagnostic details | yes | no | – | `OpenWarnings` (retained configWarning/deprecationNotice etc.) | LOCAL |
| 44 | `/cd` | change the current working directory | no | yes (default `~`) | blocked if turn pending | `request_working_directory_change` → cwd via thread settings | TS |
| 45 | `/pwd` (`/cwd`) | show the current working directory | yes | yes (rejects args) | – | info message | LOCAL |
| 46 | `/usage` | view account usage or use a usage limit reset | yes | yes (`daily|weekly|cumulative`) | ChatGPT backend auth | `account/usage/read`, `account/rateLimitResetCredit/consume` | AS |
| 47 | `/debug-config` | show config layers and requirement sources for debugging | yes | no | – | `add_debug_config_output` | LOCAL |
| 48 | `/title` | configure which items appear in the terminal title | yes | yes | – | terminal-title setup (NOT thread rename) | LOCAL |
| 49 | `/statusline` | configure which items appear in the status line | yes | yes | – | status-line setup | LOCAL |
| 50 | `/theme` | choose a syntax highlighting theme | no | no | – | theme picker | LOCAL |
| 51 | `/pets` (`/pet`) | choose or hide the terminal pet | no | yes | – | picker | LOCAL |
| 52 | `/mcp` | list MCP tools; /mcp verbose or /mcp login <name> [--environment <id>] | yes | yes | – | `mcpServerStatus/list`; `login` → `mcpServer/oauth/login` (`:877-929`) | AS |
| 53 | `/apps` | manage apps | yes | no | connectors enabled | `apps/list` | AS |
| 54 | `/plugins` | browse plugins | yes | no | plugins flag | `plugin/list` etc. | AS |
| 55 | `/logout` | log out of Codex | no | no | – | `AppEvent::Logout` → `account/logout` | AS |
| 56 | `/quit` | exit Codex | yes | no | – | `request_quit_without_confirmation` | LOCAL |
| 57 | `/exit` | exit Codex | yes | no | – | same | LOCAL |
| 58 | `/feedback` | send logs to maintainers or save a ZIP | yes | no | – | `OpenFeedback` → `feedback/upload` / `feedback/save` | AS |
| 59 | `/rollout` | print the rollout file path | yes | no | **debug builds only** | info message | LOCAL |
| 60 | `/ps` | list background terminals | yes | no | – | `thread/backgroundTerminals/list` | AS |
| 61 | `/stop` (`/clean`) | stop all background terminals | yes | no | – | `thread/backgroundTerminals/clean` | AS |
| 62 | `/clear` | clear the terminal and start a new chat | no | yes (name) | – | `ClearUi{name}` → new `thread/start` | AS |
| 63 | `/test-approval` | test approval request | yes | no | **debug builds only** | fakes an apply-patch approval locally | LOCAL |
| 64 | `/subagents` (MultiAgents) | switch between this session's subagents | yes | no | – | `OpenAgentPicker` | LOCAL |
| 65 | `/debug-m-drop` | DO NOT USE | no | no | – | stub message "Memory maintenance" | LOCAL stub |
| 66 | `/debug-m-update` | DO NOT USE | no | no | – | stub | LOCAL stub |

Not present at 0.173: `/undo`, `/rollback`, `/approvals`, `/fast` as an enum variant (it is dynamic),
`/compact` is present, `/title` is the terminal-title configurator (thread rename is `/rename`).


