import { createHash } from "node:crypto";
import { daemonRequest, inventoryAgent } from "./daemon.js";
import { grantedHome, readHomeAgents } from "./machine-home.js";
import { workspaceLayout } from "./workspace-layout.js";
import { projectIdentity, worktreeProjectId } from "./project-identity.js";

export const workspaceFeatures = Object.freeze({
  version: 1,
  inventory: true,
  scopedInventory: true,
  management: true,
  operationStatus: true,
  projectOrder: true,
  removeWorktreeLocal: true,
  layout: true,
  layoutSelection: true,
  // Browser streams (browser.* operations) and saved workspaces opened by ID.
  browser: true,
});
export const workspaceOperations = [
  "workspace.catalog",
  "workspace.layout",
  "workspace.selectTab",
  "workspace.inventory",
  "workspace.operation",
  "workspace.spawn",
  "workspace.createWorktree",
  "workspace.terminal",
  "workspace.rename",
  "workspace.stop",
  "workspace.removeProject",
  "workspace.migrateWorktrees",
  "workspace.removeWorktreeLocal",
  "workspace.reorderProjects",
];
const fail = (code, message) => {
  throw new Error(`workspace_${code}: ${message}`);
};
const bounded = (value, max) =>
  typeof value === "string" &&
  value.trim().length > 0 &&
  Buffer.byteLength(value) <= max &&
  !/[\x00-\x1f\x7f]/.test(value);
const promptText = (value) =>
  typeof value === "string" &&
  value.trim().length > 0 &&
  Buffer.byteLength(value) <= 65536 &&
  !/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/.test(value);
// Spawn instructions are optional: blank means no instructions.
const optionalPromptText = (value) =>
  typeof value === "string" &&
  Buffer.byteLength(value) <= 65536 &&
  (value.trim().length === 0 || promptText(value));
// Config map keys are opaque strings, not process or filesystem identifiers.
const configKey = (value) =>
  typeof value === "string" &&
  value.length > 0 &&
  Buffer.byteLength(value) <= 128 &&
  !/[\x00-\x1f\x7f-\x9f]/.test(value);
const identifier = (value) =>
  typeof value === "string" && /^[A-Za-z0-9_-]{1,128}$/.test(value);
const validOperation = (value) =>
  typeof value === "string" && /^[A-Za-z0-9_-]{8,128}$/.test(value);

// Daemon paths are inventory data and can contain characters mobile targets forbid.
const inventoryPath = (value) =>
  typeof value === "string" && value.length > 0 && !value.includes("\0");

const projectEntry = (p) =>
  p != null &&
  inventoryPath(p.project_root) &&
  typeof p.name === "string" &&
  typeof p.available === "boolean" &&
  (p.error == null || typeof p.error === "string") &&
  p.counts != null &&
  typeof p.counts === "object" &&
  !Array.isArray(p.counts);

const entryValid = {
  projects: projectEntry,
  worktrees: (w) =>
    w != null &&
    inventoryPath(w.project_root) &&
    identifier(w.id) &&
    typeof w.name === "string" &&
    inventoryPath(w.path) &&
    typeof w.branch === "string" &&
    (w.parent_worktree_id == null || identifier(w.parent_worktree_id)) &&
    (w.base_branch == null || typeof w.base_branch === "string") &&
    ["active", "merging", "merged", "failed", "cleaned"].includes(w.status) &&
    Array.isArray(w.agent_ids) &&
    w.agent_ids.every(identifier),
  agents: (a) =>
    a != null &&
    identifier(a.id) &&
    typeof a.name === "string" &&
    typeof a.agent_type === "string" &&
    typeof a.state === "string" &&
    (a.worktree_id == null || identifier(a.worktree_id)) &&
    (a.phase == null || typeof a.phase === "string") &&
    (a.idle_seconds == null || Number.isFinite(a.idle_seconds)) &&
    (a.started_at == null || typeof a.started_at === "string"),
};

/** @param {Parameters<typeof daemonRequest>[2] & {projectId?: string}} options */
async function readInventory(machine, kind, options = {}) {
  const { projectId = null, ...requestOptions } = options;
  const reply = await daemonRequest(
    machine.socket,
    {
      type: "inventory",
      kind,
      ...(projectId === null ? {} : { project_root: projectId }),
    },
    requestOptions,
  ).catch(() => fail("unsupported", "Bounded project metadata unavailable"));
  const rows = reply[kind];
  if (
    reply.type !== "inventory" ||
    (reply.project_root ?? null) !== projectId ||
    typeof reply.complete !== "boolean" ||
    !Array.isArray(rows) ||
    rows.length > 4096 ||
    !rows.every(entryValid[kind]) ||
    new Set(
      rows.map((row) =>
        kind === "projects"
          ? row.project_root
          : JSON.stringify([row.project_root, row.id]),
      ),
    ).size !== rows.length ||
    (kind === "projects" && reply.complete && rows.some((p) => !p.available))
  )
    fail("unsupported", "Bounded project metadata unavailable");
  return reply;
}

const inventoryProject = (p) => ({
  id: p.project_root,
  name: p.name,
  available: p.available,
  error: p.error ?? null,
  counts: p.counts,
  // Protocol 23 git identity (C1). Undefined from older daemons, so JSON leaves it out.
  identity: projectIdentity(p),
});

const inventoryWorktree = (w) => ({
  projectId: w.project_root,
  id: w.id,
  name: w.name,
  path: w.path,
  branch: w.branch,
  parentWorktreeId: w.parent_worktree_id ?? null,
  baseBranch: w.base_branch ?? null,
  status: w.status,
  agentIds: w.agent_ids,
  // The owning project's git project ID (C1); `projectId` stays the project root.
  gitProjectId: worktreeProjectId(w),
});

/**
 * Whether `projectId` is a registered, available project on `machine` (browser streams).
 * @param {any} machine
 * @param {string} projectId
 * @param {{ signal?: AbortSignal }} [options]
 */
export async function registeredAvailableProject(
  machine,
  projectId,
  { signal } = {},
) {
  const { projects } = await readInventory(machine, "projects", { signal });
  return projects.some(
    (p) => p.project_root === projectId && p.available === true,
  );
}

/** Projects whose saved layouts one metadata read loads; more keep the agent list. */
const maxLayoutReads = 64;

/**
 * Each available project's saved workspaces, so the phone lists rows in the desktop's
 * order with its pane and tab counts. The reads run beside the projects and worktrees
 * queries (one stage, each shorter than a daemon request), from the agents inventory's
 * project list. A layout that can't be read leaves its project without `workspaces`,
 * and the phone falls back to listing agents.
 */
async function savedWorkspaces(machine, projects, signal) {
  const rows = Array.isArray(projects)
    ? projects.filter((p) => p?.available === true).slice(0, maxLayoutReads)
    : [];
  const entries = await Promise.all(
    rows.map(async (project) => {
      try {
        const workspaces = await workspaceLayout({
          projectId: project.project_root,
          request: (ipc) =>
            daemonRequest(machine.socket, ipc, {
              signal,
              timeout: 2500,
              maxFrameBytes: 6 * 1024 * 1024,
            }),
        }).summaries();
        return [project.project_root, workspaces];
      } catch {
        return null;
      }
    }),
  );
  return new Map(/** @type {[string, unknown][]} */ (entries.filter(Boolean)));
}

/** Metadata failures preserve the independent agents projection. */
export async function projectMetadata(
  machine,
  { signal = undefined, agentsInventory = undefined } = {},
) {
  const query = (kind) => readInventory(machine, kind, { signal });
  const [projects, worktrees, layouts] = await Promise.allSettled([
    query("projects"),
    query("worktrees"),
    savedWorkspaces(machine, agentsInventory?.projects, signal),
  ]);
  const saved = layouts.status === "fulfilled" ? layouts.value : new Map();
  const projectRows =
    projects.status === "fulfilled" ? projects.value.projects : [];
  const availability = new Map(
    projectRows.map((p) => [p.project_root, p.available]),
  );
  const projectsMatch = (rows) =>
    Array.isArray(rows) &&
    rows.length === availability.size &&
    rows.every(
      (p) =>
        projectEntry(p) && availability.get(p.project_root) === p.available,
    ) &&
    new Set(rows.map((p) => p.project_root)).size === availability.size;
  // A registration change can leave individually complete reports out of sync.
  const projectsAgree =
    projects.status === "fulfilled" &&
    worktrees.status === "fulfilled" &&
    projectsMatch(worktrees.value.projects) &&
    worktrees.value.worktrees.every(
      (w) => availability.get(w.project_root) === true,
    ) &&
    (agentsInventory === undefined || projectsMatch(agentsInventory.projects));
  const complete =
    projectsAgree &&
    projects.value.complete &&
    worktrees.status === "fulfilled" &&
    worktrees.value.complete;
  const unavailable = projectRows.filter((p) => !p.available);
  const knownUnavailable =
    unavailable.length > 0 &&
    projectsAgree &&
    !projects.value.complete &&
    worktrees.status === "fulfilled" &&
    !worktrees.value.complete;
  return {
    metadataStatus: complete ? "complete" : "partial",
    projectListAuthoritative: complete || knownUnavailable,
    metadataError: complete
      ? null
      : knownUnavailable
        ? `Unavailable projects: ${unavailable.map((p) => p.name || p.project_root).join(", ")}.`
        : "Project metadata incomplete or unsupported; refresh to retry",
    projects: projectRows.map((p) =>
      saved.has(p.project_root)
        ? { ...inventoryProject(p), workspaces: saved.get(p.project_root) }
        : inventoryProject(p),
    ),
    worktrees:
      worktrees.status === "fulfilled"
        ? worktrees.value.worktrees.map(inventoryWorktree)
        : [],
  };
}

const placementFields = [
  "workspaceId",
  "anchorAgentId",
  "leafId",
  "placementAction",
];
function launchPlacement(request) {
  if (!placementFields.some((field) => request[field] !== undefined))
    return null;
  const { workspaceId, anchorAgentId, leafId, placementAction } = request;
  if (
    !bounded(workspaceId, 4096) ||
    !identifier(anchorAgentId) ||
    !Number.isSafeInteger(leafId) ||
    leafId < 0 ||
    !["tab", "splitBelow"].includes(placementAction) ||
    request.target === "newWorktree"
  )
    fail("invalid", "Exact workspace, pane and placement action required");
  return { workspaceId, anchorAgentId, leafId, action: placementAction };
}

async function scopedInventory(machine, kind, projectId, signal) {
  const reply = await readInventory(machine, kind, { projectId, signal });
  if (
    reply.complete !== true ||
    !Array.isArray(reply.projects) ||
    reply.projects.length !== 1 ||
    !projectEntry(reply.projects[0]) ||
    reply.projects[0].project_root !== projectId ||
    !reply.projects[0].available ||
    reply[kind].some((row) => row.project_root !== projectId)
  )
    fail("unsupported", "Complete authoritative project metadata required");
  return reply[kind];
}

const fields = {
  "workspace.spawn": [
    "target",
    "worktreeId",
    "parentWorktreeId",
    "name",
    "base",
    "agentType",
    "presetId",
    "prompt",
    "planMode",
    "fetchBase",
    "allowLocalBase",
    ...placementFields,
  ],
  "workspace.createWorktree": [
    "name",
    "base",
    "parentWorktreeId",
    "fetchBase",
    "allowLocalBase",
  ],
  "workspace.terminal": ["target", "worktreeId", ...placementFields],
  "workspace.rename": ["agentId", "name"],
  "workspace.stop": ["agentId", "confirm"],
  "workspace.removeProject": ["confirm"],
  "workspace.migrateWorktrees": ["apply", "confirm"],
  "workspace.removeWorktreeLocal": ["worktreeId", "confirm"],
  "workspace.reorderProjects": ["projectIds"],
};
const fingerprint = (request) =>
  JSON.stringify(
    Object.keys(request)
      .filter((k) => !["id", "clientId", "version"].includes(k))
      .sort()
      .map((k) => [k, request[k]]),
  );

/** Fetch-first worktrees (C6) need protocol 24 (C7). */
export const fetchFirstProtocol = 24;

/**
 * The C6 flags for a new worktree (Rev 2.1). `fetchBase` fetches the base from the remote first;
 * `allowLocalBase` is the explicit "Use local <base> at <sha>" choice: create from the local tip
 * and do not fetch, so the daemon gets `fetch_base: false, allow_local_base: true`. Both need
 * protocol 24; an older daemon is refused rather than sent the request without the fetch.
 * Nested worktrees never fetch, so the flags are refused there.
 */
async function fetchFirst(machine, r, signal, check) {
  if (r.fetchBase === undefined && r.allowLocalBase === undefined) return {};
  if (
    (r.fetchBase !== undefined && typeof r.fetchBase !== "boolean") ||
    (r.allowLocalBase !== undefined && typeof r.allowLocalBase !== "boolean")
  )
    fail("invalid", "fetchBase and allowLocalBase must be booleans");
  if (r.parentWorktreeId !== undefined)
    fail(
      "invalid",
      "A child worktree starts from its parent and never fetches",
    );
  if (r.allowLocalBase === true && r.fetchBase === true)
    fail("invalid", "Use the local base or fetch it, not both");
  if (r.fetchBase !== true && r.allowLocalBase !== true) return {};
  const health = await daemonRequest(
    machine.socket,
    { type: "health" },
    { signal },
  );
  check();
  if (
    !Number.isInteger(health.protocol_version) ||
    health.protocol_version < fetchFirstProtocol
  )
    fail(
      "unsupported",
      "Update the machine's daemon to fetch the base before creating a worktree",
    );
  return r.allowLocalBase === true
    ? { fetch_base: false, allow_local_base: true }
    : { fetch_base: true };
}

/** Only a top-level create or spawn that fetches can answer `worktree_fetch_failed` (C6 Rev 2.1). */
const ipcFetches = (ipc) =>
  ["create_worktree", "spawn"].includes(ipc?.type) && ipc.fetch_base === true;

/** `worktree_fetch_failed` (C6) as the phone sees it; anything malformed is an unexpected receipt. */
function fetchFailure(reply, projectRoot) {
  const reasonText =
    typeof reply.reason === "string"
      ? reply.reason.replace(/[\x00-\x1f\x7f]+/g, " ").trim()
      : "";
  if (
    reply.project_root !== projectRoot ||
    !bounded(reply.base, 256) ||
    !reasonText ||
    Buffer.byteLength(reasonText) > 2048 ||
    (reply.local_tip != null &&
      !(
        typeof reply.local_tip === "string" &&
        /^[0-9a-f]{40}(?:[0-9a-f]{24})?$/.test(reply.local_tip)
      ))
  )
    throw new Error("Unexpected daemon receipt");
  return {
    base: reply.base,
    reason: reasonText,
    localTip: reply.local_tip ?? null,
  };
}

/** Operations on a whole registered project, which may be unavailable. */
const projectWide = ["workspace.removeProject", "workspace.migrateWorktrees"];

const nullableText = (value) => value === null || typeof value === "string";

/**
 * The daemon's `worktree_migration` receipt (`pu migrate-worktrees --json`'s
 * report) as the phone sees it; anything malformed is an unexpected receipt.
 */
function migrationReceipt(reply, projectRoot) {
  const report = reply.report;
  if (
    reply.project_root !== projectRoot ||
    report == null ||
    typeof report !== "object" ||
    typeof report.applied !== "boolean" ||
    typeof report.alreadyMigrated !== "boolean" ||
    !(report.backup == null || typeof report.backup === "string") ||
    !Array.isArray(report.worktrees) ||
    report.worktrees.length > 4096 ||
    !report.worktrees.every(
      (w) =>
        w != null &&
        typeof w.worktreeId === "string" &&
        typeof w.branch === "string" &&
        nullableText(w.previousBase ?? null) &&
        nullableText(w.parentWorktreeId ?? null) &&
        typeof w.disposition === "string",
    ) ||
    (reply.recovery_needed != null &&
      typeof reply.recovery_needed !== "boolean")
  )
    throw new Error("Unexpected daemon migration receipt");
  return {
    applied: report.applied,
    alreadyMigrated: report.alreadyMigrated,
    backup: report.backup ?? null,
    worktrees: report.worktrees.map((w) => ({
      worktreeId: w.worktreeId,
      branch: w.branch,
      previousBase: w.previousBase ?? null,
      parentWorktreeId: w.parentWorktreeId ?? null,
      disposition: w.disposition,
    })),
    recoveryNeeded: reply.recovery_needed === true,
  };
}

/** Shared process ledger is device-scoped; socket disposal never authorizes replay. */
export function workspaceConnection({
  identity,
  permission,
  management,
  homeGrant = (_machineId) => null,
  ledger,
  daemons,
}) {
  let disposed = false;
  const pending = new Set();
  const allowed = (mutation) => {
    if (
      disposed ||
      !["view", "control"].includes(permission()) ||
      (mutation && (permission() !== "control" || !management()))
    )
      fail("permission", "Current device grant does not allow this operation");
  };
  const visible = (record, homeBinding) => {
    allowed(false);
    if (homeBinding && homeGrant(homeBinding.machine) !== homeBinding.scope)
      fail("permission", "Home grant removed");
    return permission() === "control" && management()
      ? record
      : {
          operationId: record.operationId,
          state: record.state,
          message:
            "Workspace management permission removed; mutation may already have committed",
        };
  };
  const registeredProject = async (machine, r, signal, check) => {
    if (homeGrant(machine.id) === r.projectId) {
      const home = await grantedHome(machine, homeGrant, { signal }, check);
      if (
        !home ||
        ![
          "workspace.inventory",
          "workspace.catalog",
          "workspace.rename",
          "workspace.stop",
          "workspace.spawn",
          "workspace.terminal",
        ].includes(r.op)
      )
        fail(
          "target",
          "Operation requires a registered Git project or granted Home workspace",
        );
      if (
        !home.available &&
        !["workspace.inventory", "workspace.rename", "workspace.stop"].includes(
          r.op,
        )
      )
        fail("target", "Home is unavailable");
      return {
        id: home.scope,
        name: "Home",
        available: home.available,
        isMachineHome: true,
      };
    }
    const { projects } = await readInventory(machine, "projects", { signal });
    check();
    const project = projects.find((p) => p.project_root === r.projectId);
    // An unavailable project can still be removed or converted (an old worktree
    // manifest is what makes it unavailable); nothing else runs in one.
    if (!project || (!project.available && !projectWide.includes(r.op)))
      fail("target", "Registered available project required");
    return inventoryProject(project);
  };
  const resolve = async (r, signal, check) => {
    if (!identifier(r.machine) || !bounded(r.projectId, 4096))
      fail("invalid", "Exact machine and registered project required");
    const machine = await daemons.resolve(r.machine);
    check();
    const project = await registeredProject(machine, r, signal, check);
    if (projectWide.includes(r.op)) return { machine, project };
    if (project.isMachineHome) {
      const [agents, health] = await Promise.all([
        readHomeAgents(machine, { scope: project.id }, { signal }, check),
        daemonRequest(machine.socket, { type: "health" }, { signal }),
      ]);
      return { machine, project, worktrees: [], agents, health };
    }

    // A scoped read can inspect a directory even after it leaves the registry.
    // Keep the global membership check separate from the worktree and agent reads.
    const needsAgents = [
      "workspace.rename",
      "workspace.stop",
      "workspace.inventory",
    ].includes(r.op);
    const [worktrees, agents, health] = await Promise.all([
      scopedInventory(machine, "worktrees", project.id, signal),
      needsAgents ? scopedInventory(machine, "agents", project.id, signal) : [],
      r.op === "workspace.inventory"
        ? daemonRequest(machine.socket, { type: "health" }, { signal })
        : null,
    ]);
    check();
    return { machine, project, worktrees, agents, health };
  };
  // Project order is per machine: every listed root must be registered there.
  const resolveOrder = async (r, signal, check) => {
    if (
      !identifier(r.machine) ||
      !Array.isArray(r.projectIds) ||
      r.projectIds.length === 0 ||
      r.projectIds.length > 4096 ||
      r.projectIds.some((id) => !bounded(id, 4096)) ||
      new Set(r.projectIds).size !== r.projectIds.length
    )
      fail(
        "invalid",
        "Exact machine and distinct registered projects required",
      );
    const machine = await daemons.resolve(r.machine);
    check();
    const { projects } = await readInventory(machine, "projects", { signal });
    check();
    if (
      !r.projectIds.every((id) => projects.some((p) => p.project_root === id))
    )
      fail("target", "Every project must be registered on this machine");
    return { machine, project: null };
  };
  const catalog = async (machine, projectId, signal, check, isHome = false) => {
    const config = await daemonRequest(
      machine.socket,
      { type: "get_config", project_root: projectId },
      { signal },
    );
    check();
    if (
      config.type !== "config_report" ||
      !Array.isArray(config.agents) ||
      config.agents.length > 256 ||
      typeof config.terminal_available !== "boolean" ||
      config.agents.some(
        (a) => !configKey(a.id) || typeof a.available !== "boolean",
      )
    )
      fail("unsupported", "Daemon lacks canonical workspace catalog");
    const agents = config.agents.map((a) => ({
      id: a.id,
      name: a.name,
      available: a.available,
    }));
    if (isHome)
      return {
        agents,
        presets: [],
        terminalAvailable: config.terminal_available,
        complete: true,
      };
    let presets = [],
      complete = true;
    try {
      const defs = await daemonRequest(
        machine.socket,
        { type: "list_agent_defs", project_root: projectId },
        { signal },
      );
      check();
      if (
        defs.type !== "agent_def_list" ||
        !Array.isArray(defs.agent_defs) ||
        defs.agent_defs.length > 256
      )
        throw new Error("Unsupported presets");
      presets = defs.agent_defs
        .filter(
          (d) =>
            !d.command &&
            !d.template &&
            promptText(d.inline_prompt) &&
            identifier(d.name) &&
            agents.some((a) => a.id === d.agent_type && a.available),
        )
        .map((d) => ({
          id: d.name,
          name: d.name,
          agentType: d.agent_type,
          prompt: d.inline_prompt,
        }));
    } catch {
      complete = false;
    }
    check();
    return {
      agents,
      presets,
      terminalAvailable: config.terminal_available,
      complete,
    };
  };
  const request = async (r) => {
    allowed(false);
    const key = `${identity.deviceId ?? identity.clientId}:${r.operationId}`;
    if (r.op === "workspace.operation") {
      if (!validOperation(r.operationId))
        fail("invalid", "Operation ID required");
      const receipt = ledger.get(key);
      return visible(
        receipt?.result ?? {
          operationId: r.operationId,
          state: "unknown",
          message:
            "No process-lifetime record; do not resend. Refresh inventory and review before a new launch.",
        },
        receipt?.homeBinding,
      );
    }
    const selecting = r.op === "workspace.selectTab";
    const mutation = ![
      "workspace.catalog",
      "workspace.inventory",
      "workspace.layout",
    ].includes(r.op);
    allowed(mutation);
    const homeScope = homeGrant(r.machine) === r.projectId ? r.projectId : null;
    let entry;
    if (mutation && !selecting) {
      if (!validOperation(r.operationId))
        fail("invalid", "Operation ID requires 8–128 safe ASCII characters");
      const accepted = new Set([
        "version",
        "id",
        "clientId",
        "op",
        "operationId",
        "machine",
        "projectId",
        ...(fields[r.op] ?? []),
      ]);
      if (!fields[r.op] || Object.keys(r).some((k) => !accepted.has(k)))
        fail("invalid", "Unsupported operation fields");
      const payload = fingerprint(r);
      const existing = ledger.get(key);
      if (existing) {
        if (existing.payload !== payload)
          fail("duplicate", "Operation ID belongs to a different form");
        if (existing.result.state === "pending")
          fail(
            "duplicate",
            "Operation in flight; query workspace.operation with the same operationId",
          );
        return visible(existing.result, existing.homeBinding);
      }
      if (ledger.size >= 2048)
        fail("capacity", "Operation ledger full; no mutation dispatched");
      entry = {
        payload,
        homeBinding:
          homeScope === null ? null : { machine: r.machine, scope: homeScope },
        result: { operationId: r.operationId, state: "pending" },
      };
      ledger.set(key, entry);
    }
    const abort = new AbortController();
    pending.add(abort);
    let dispatched = false;
    const check = () => {
      allowed(mutation);
      if (homeScope !== null && homeGrant(r.machine) !== homeScope)
        fail("permission", "Home grant removed");
      if (abort.signal.aborted) fail("permission", "Operation fenced");
    };
    try {
      const { machine, project, worktrees, agents, health } = await (
        r.op === "workspace.reorderProjects" ? resolveOrder : resolve
      )(r, abort.signal, check);
      if (r.op === "workspace.catalog") {
        const choices = await catalog(
          machine,
          project.id,
          abort.signal,
          check,
          project.isMachineHome,
        );
        await registeredProject(machine, r, abort.signal, check);
        return choices;
      }
      if (r.op === "workspace.inventory") {
        if (
          health.type !== "health_report" ||
          !Number.isInteger(health.protocol_version)
        )
          fail("unsupported", "Daemon health unavailable");
        const currentProject = await registeredProject(
          machine,
          r,
          abort.signal,
          check,
        );
        return {
          machine: machine.id,
          project: currentProject,
          agents: agents.map((a) => inventoryAgent(a, health.protocol_version)),
          worktrees: worktrees.map(inventoryWorktree),
        };
      }
      const layout =
        project &&
        workspaceLayout({
          projectId: project.id,
          request: async (ipc) => {
            check();
            return await daemonRequest(machine.socket, ipc, {
              signal: abort.signal,
              timeout: 2500,
              maxFrameBytes: 6 * 1024 * 1024,
            });
          },
        });
      const layoutAnchor = async (agentId) => {
        if (!identifier(agentId)) fail("invalid", "Exact agent required");
        const agents = await scopedInventory(
          machine,
          "agents",
          project.id,
          abort.signal,
        );
        check();
        const anchors = agents.filter((agent) => agent.id === agentId);
        const [anchor] = anchors;
        if (
          anchors.length !== 1 ||
          (anchor.worktree_id != null && !identifier(anchor.worktree_id))
        )
          fail("target", "Agent must belong to the registered project");
        return anchor;
      };
      if (r.op === "workspace.layout" && r.agentId === undefined) {
        // A workspace with no agent (browser tabs only) opens by its saved ID.
        if (!bounded(r.workspaceId, 4096))
          fail("invalid", "Exact agent or saved workspace required");
        const result = await layout.projectById(r.workspaceId);
        await registeredProject(machine, r, abort.signal, check);
        return result;
      }
      if (r.op === "workspace.layout") {
        const anchor = await layoutAnchor(r.agentId);
        const result = await layout.project(anchor.id, anchor.worktree_id);
        await registeredProject(machine, r, abort.signal, check);
        return result;
      }
      if (selecting) {
        const { workspaceId, anchorAgentId, leafId, surfaceId } = r;
        const accepted = new Set([
          "version",
          "id",
          "clientId",
          "op",
          "machine",
          "projectId",
          "workspaceId",
          "anchorAgentId",
          "leafId",
          "surfaceId",
        ]);
        if (
          Object.keys(r).some((key) => !accepted.has(key)) ||
          !bounded(workspaceId, 4096) ||
          !Number.isSafeInteger(leafId) ||
          leafId < 0 ||
          !Number.isSafeInteger(surfaceId) ||
          surfaceId < 0
        )
          fail("invalid", "Exact workspace, pane and tab required");
        const anchor = await layoutAnchor(anchorAgentId);
        await registeredProject(machine, r, abort.signal, check);
        await layout.select(
          { workspaceId, anchorAgentId, leafId, surfaceId },
          anchor.worktree_id,
        );
        check();
        return { selected: true };
      }
      const placement = launchPlacement(r);
      if (placement && project?.isMachineHome)
        fail("target", "Pane placement requires a registered project");
      let savedWorkspace = false;
      if (r.name !== undefined && !bounded(r.name, 80))
        fail("invalid", "Name requires 1–80 UTF-8 bytes");
      if (
        r.base !== undefined &&
        (!bounded(r.base, 128) ||
          !/^[A-Za-z0-9][A-Za-z0-9_./-]*$/.test(r.base) ||
          r.base.includes(".."))
      )
        fail("invalid", "Base requires a bounded git reference");
      let ipc;
      if (r.op === "workspace.reorderProjects") {
        // Health alone carries the version; an older daemon can't parse the request.
        const health = await daemonRequest(
          machine.socket,
          { type: "health" },
          { signal: abort.signal },
        );
        check();
        if (
          !Number.isInteger(health.protocol_version) ||
          health.protocol_version < 14
        )
          fail(
            "unsupported",
            "Update the machine's daemon to reorder projects",
          );
        ipc = { type: "reorder_projects", project_roots: r.projectIds };
      } else if (["workspace.rename", "workspace.stop"].includes(r.op)) {
        if (!identifier(r.agentId)) fail("invalid", "Exact agent required");
        if (!agents.some((a) => a.id === r.agentId))
          fail(
            "target",
            "Agent does not belong to this project on this machine",
          );
        if (r.op === "workspace.rename") {
          if (!bounded(r.name, 80)) fail("invalid", "Name required");
          ipc = {
            type: "rename",
            project_root: project.id,
            agent_id: r.agentId,
            name: r.name,
          };
        } else {
          if (r.confirm !== true)
            fail("invalid", "Explicit stop confirmation required");
          ipc = {
            type: "kill",
            project_root: project.id,
            target: { agent: r.agentId },
            exclude: [],
          };
        }
      } else if (r.op === "workspace.removeWorktreeLocal") {
        if (r.confirm !== true)
          fail("invalid", "Explicit local removal confirmation required");
        if (
          !identifier(r.worktreeId) ||
          !worktrees.some((w) => w.id === r.worktreeId)
        )
          fail("target", "Exact project worktree required");
        ipc = {
          type: "delete_worktree_local",
          project_root: project.id,
          worktree_id: r.worktreeId,
        };
      } else if (r.op === "workspace.removeProject") {
        if (r.confirm !== true)
          fail("invalid", "Explicit removal confirmation required");
        // Health alone carries the version; inspect would also read every manifest.
        const health = await daemonRequest(
          machine.socket,
          { type: "health" },
          { signal: abort.signal },
        );
        check();
        if (
          !Number.isInteger(health.protocol_version) ||
          health.protocol_version < 13
        )
          fail("unsupported", "Update the machine's daemon to remove projects");
        // The daemon suspends resumable agents and reports sessions it had to stop.
        ipc = {
          type: "remove_project",
          project_root: project.id,
          suspend_agents: true,
        };
      } else if (r.op === "workspace.migrateWorktrees") {
        // A preview only reads the manifest; converting it needs explicit confirmation.
        if (
          (r.apply !== undefined && typeof r.apply !== "boolean") ||
          (r.confirm !== undefined && typeof r.confirm !== "boolean")
        )
          fail("invalid", "apply and confirm must be booleans");
        if (r.apply === true && r.confirm !== true)
          fail("invalid", "Explicit conversion confirmation required");
        // The daemon checks the device's `projects` grant, as for reopening the project.
        ipc = {
          type: "migrate_worktrees",
          project_root: project.id,
          apply: r.apply === true,
        };
      } else if (r.op === "workspace.createWorktree") {
        if (!bounded(r.name, 80)) fail("invalid", "Worktree name required");
        ipc = {
          type: "create_worktree",
          project_root: project.id,
          name: r.name,
          ...(r.base ? { base: r.base } : {}),
          ...(await fetchFirst(machine, r, abort.signal, check)),
        };
      } else {
        if (project.isMachineHome && r.target !== "root")
          fail("target", "Home launches start at the machine account’s root");
        if (
          ![
            "root",
            "worktree",
            ...(r.op === "workspace.spawn" ? ["newWorktree"] : []),
          ].includes(r.target)
        )
          fail("invalid", "Explicit launch target required");
        if (r.target === "worktree") {
          if (
            !identifier(r.worktreeId) ||
            !worktrees.some(
              (w) => w.id === r.worktreeId && w.status === "active",
            )
          )
            fail("target", "Exact active project worktree required");
          if (r.base !== undefined)
            fail("invalid", "Existing worktree forbids base");
        } else if (
          r.worktreeId !== undefined ||
          (r.target === "root" && r.base !== undefined)
        )
          fail("invalid", "Root/new target cannot include existing worktree");
        if (r.target === "newWorktree" && !bounded(r.name, 80))
          fail("invalid", "New worktree name required");
        if (
          r.target !== "newWorktree" &&
          (r.fetchBase !== undefined || r.allowLocalBase !== undefined)
        )
          fail("invalid", "Fetching a base applies to a new worktree only");
        const choices = await catalog(
          machine,
          project.id,
          abort.signal,
          check,
          project.isMachineHome,
        );
        let prompt = "",
          agent = "terminal";
        if (r.op === "workspace.spawn") {
          if (
            !configKey(r.agentType) ||
            !choices.agents.some((a) => a.id === r.agentType && a.available)
          )
            fail("unsupported", "Agent unavailable");
          if (
            !optionalPromptText(r.prompt) ||
            (r.planMode !== undefined && typeof r.planMode !== "boolean")
          )
            fail(
              "invalid",
              "Bounded instructions and boolean plan mode required",
            );
          const instructions = r.prompt.trim().length === 0 ? "" : r.prompt;
          prompt = instructions;
          agent = r.agentType;
          if (r.presetId !== undefined) {
            const preset = choices.presets.find(
              (p) => p.id === r.presetId && p.agentType === agent,
            );
            if (!preset)
              fail("target", "Preset unavailable for selected agent");
            prompt = instructions
              ? `${preset.prompt}\n\n${instructions}`
              : preset.prompt;
          }
          if (Buffer.byteLength(prompt) > 65536)
            fail("invalid", "Expanded preset prompt exceeds 65536 UTF-8 bytes");
          // Plan mode needs an effective prompt; the daemon rejects it otherwise.
          if (r.planMode === true && prompt.length === 0)
            fail("invalid", "Plan mode requires instructions or a preset");
        } else if (!choices.terminalAvailable)
          fail("unsupported", "Terminal unavailable");
        if (placement) {
          const anchor = await layoutAnchor(placement.anchorAgentId);
          if ((anchor.worktree_id ?? null) !== (r.worktreeId ?? null))
            fail("target", "The target pane is in another worktree");
          savedWorkspace = await layout.validate(placement, r.worktreeId);
        }
        ipc = {
          type: "spawn",
          project_root: project.id,
          agent,
          prompt,
          root: r.target === "root",
          ...(r.target === "worktree" ? { worktree: r.worktreeId } : {}),
          ...(r.name ? { name: r.name } : {}),
          ...(r.base ? { base: r.base } : {}),
          plan_mode: r.planMode === true,
          ...(r.target === "newWorktree"
            ? await fetchFirst(machine, r, abort.signal, check)
            : {}),
        };
      }
      if (r.parentWorktreeId !== undefined) {
        if (
          !identifier(r.parentWorktreeId) ||
          !worktrees.some(
            (worktree) =>
              worktree.id === r.parentWorktreeId &&
              worktree.status === "active",
          )
        )
          fail("target", "Exact active project parent worktree required");
        if (
          r.op !== "workspace.createWorktree" &&
          !(r.op === "workspace.spawn" && r.target === "newWorktree")
        )
          fail("invalid", "Parent worktree requires a new worktree");
        ipc = {
          type: "nested_worktree",
          project_root: project.id,
          parent_worktree_id: r.parentWorktreeId,
          request: ipc,
        };
      }
      if (project && r.op !== "workspace.removeProject")
        await registeredProject(machine, r, abort.signal, check);
      if (project?.isMachineHome && ipc.type === "spawn") {
        ipc = {
          type: "spawn_machine_home",
          scope: project.id,
          request_id: createHash("sha256").update(key).digest("hex"),
          launch: { ...ipc, project_root: "" },
        };
      }
      check();
      dispatched = true;
      const reply = await daemonRequest(machine.socket, ipc, {
        signal: abort.signal,
        // Spawn can await screen-confirmed prompt delivery after committing the agent.
        // These are bridge wait caps, not bounds on daemon Git/filesystem work.
        timeout: r.op === "workspace.spawn" ? 360000 : 65000,
      });
      const expected = {
        "workspace.spawn": "spawn_result",
        "workspace.terminal": "spawn_result",
        "workspace.createWorktree": "create_worktree_result",
        "workspace.rename": "rename_result",
        "workspace.stop": "kill_result",
        "workspace.removeProject": "project_removed",
        "workspace.migrateWorktrees": "worktree_migration",
        "workspace.removeWorktreeLocal": "delete_worktree_result",
        "workspace.reorderProjects": "project_order",
      }[r.op];
      // C6: the base could not be fetched and nothing was created. The phone may retry with
      // `allowLocalBase`, the explicit "Use local <base> at <sha>" choice; never automatically.
      if (reply.type === "worktree_fetch_failed" && ipcFetches(ipc)) {
        const failure = fetchFailure(reply, project.id);
        entry.result = {
          operationId: r.operationId,
          state: "failed",
          message: `workspace_fetch_failed: Could not fetch ${failure.base} from the remote: ${failure.reason}`,
          detail: { agentId: null, worktreeId: null, fetchFailed: failure },
        };
        return visible(entry.result, entry.homeBinding);
      }
      if (
        reply.type !== expected ||
        (expected === "spawn_result" && !identifier(reply.agent_id))
      )
        throw new Error("Unexpected daemon receipt");
      // Socket/permission fencing still applies to placement and the outbound response.
      // Once the daemon returns an agent ID, the device ledger must remember that launch.
      if (expected !== "spawn_result") check();
      if (
        r.op === "workspace.removeWorktreeLocal" &&
        (reply.directory_removed !== true || reply.error != null)
      ) {
        entry.result = {
          operationId: r.operationId,
          state: "failed",
          message:
            reply.error ??
            "The daemon could not remove the worktree directory.",
        };
        return visible(entry.result, entry.homeBinding);
      }
      if (
        r.op === "workspace.removeProject" &&
        (reply.project_root !== project.id ||
          typeof reply.removed !== "boolean")
      )
        throw new Error("Unexpected daemon removal receipt");
      const migration =
        r.op === "workspace.migrateWorktrees"
          ? migrationReceipt(reply, project.id)
          : null;
      const stopped =
        r.op === "workspace.removeProject" && Array.isArray(reply.killed)
          ? reply.killed.length
          : 0;
      const result = {
        operationId: r.operationId,
        state: "succeeded",
        ...(r.op === "workspace.removeWorktreeLocal" &&
        reply.branch_deleted === false
          ? {
              message:
                "The worktree directory was removed, but its local branch remains.",
            }
          : {}),
        ...(stopped > 0
          ? {
              message: `Stopped ${stopped} session${stopped === 1 ? "" : "s"} that could not be saved for resume.`,
            }
          : {}),
        detail: {
          ...(reply.agent_id
            ? { agentId: reply.agent_id }
            : r.agentId
              ? { agentId: r.agentId }
              : {}),
          ...([
            "workspace.spawn",
            "workspace.terminal",
            "workspace.createWorktree",
          ].includes(r.op)
            ? { worktreeId: reply.worktree_id ?? null }
            : {}),
          ...(r.op === "workspace.reorderProjects"
            ? { projectIds: reply.project_roots }
            : {}),
          ...(migration ? { migration } : {}),
        },
      };
      if (placement) {
        // Retry the conditional layout update using the confirmed agent ID.
        try {
          if ((reply.worktree_id ?? null) !== (r.worktreeId ?? null))
            fail("target", "The agent started in another worktree");
          if (!savedWorkspace) {
            const anchor = await layoutAnchor(placement.anchorAgentId);
            if (
              anchor.state !== "running" ||
              (anchor.worktree_id ?? null) !== (r.worktreeId ?? null)
            )
              fail(
                "conflict",
                "The agent anchoring this workspace is no longer there",
              );
          }
          await registeredProject(machine, r, abort.signal, check);
          await layout.place(
            placement,
            r.worktreeId,
            reply.agent_id,
            savedWorkspace,
          );
        } catch (error) {
          result.message = `Agent started. Could not confirm its pane placement. ${error.message}`;
        }
      }
      entry.result = result;
    } catch (error) {
      if (!entry) throw error;
      const unsupportedRemoval =
        r.op === "workspace.removeWorktreeLocal" &&
        dispatched &&
        error.daemonCode === "PARSE_ERROR";
      const unsupportedNesting =
        r.parentWorktreeId !== undefined &&
        dispatched &&
        error.daemonCode === "PARSE_ERROR";
      // A refused conversion changed nothing, and converting again is safe
      // (an applied one reports `alreadyMigrated`): the daemon's reason is final.
      const refusedMigration =
        r.op === "workspace.migrateWorktrees" &&
        dispatched &&
        typeof error.daemonCode === "string";
      entry.result = {
        operationId: r.operationId,
        state:
          dispatched &&
          !unsupportedRemoval &&
          !unsupportedNesting &&
          !refusedMigration
            ? "uncertain"
            : "failed",
        message: unsupportedRemoval
          ? "workspace_unsupported: Update the machine's daemon to remove worktrees locally only."
          : unsupportedNesting
            ? "workspace_unsupported: Update the machine's daemon to create child worktrees."
            : refusedMigration
              ? error.daemonCode === "PARSE_ERROR"
                ? "workspace_unsupported: Update the machine's daemon to convert worktrees."
                : error.message
              : dispatched
                ? "Mutation may have committed. Refresh operation status and authoritative inventory; never automatically retry."
                : error.message,
      };
    } finally {
      abort.abort();
      pending.delete(abort);
    }
    return visible(entry.result, entry.homeBinding);
  };
  return {
    request,
    changed() {
      for (const abort of pending) abort.abort();
    },
    dispose() {
      disposed = true;
      for (const abort of pending) abort.abort();
    },
  };
}
