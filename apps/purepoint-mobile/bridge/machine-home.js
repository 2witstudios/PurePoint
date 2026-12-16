import { daemonRequest } from "./daemon.js";

export const isHomeAgent = (id) =>
  typeof id === "string" && id.startsWith("ag-home-");

export async function probeHome(machine, options = {}) {
  const reply = await daemonRequest(
    machine.socket,
    { type: "open_machine_home" },
    options,
  );
  if (
    reply.type !== "machine_home" ||
    typeof reply.scope !== "string" ||
    typeof reply.cwd !== "string" ||
    typeof reply.available !== "boolean"
  )
    throw new Error("This machine cannot report its Home workspace");
  return reply;
}

export async function grantedHome(machine, homeGrant, options, check) {
  const scope = homeGrant(machine.id);
  if (scope == null) return null;
  const home = await probeHome(machine, options);
  check();
  if (home.scope !== scope || homeGrant(machine.id) !== scope) return null;
  return home;
}

export async function readHomeAgents(machine, home, options, check) {
  const reply = await daemonRequest(
    machine.socket,
    {
      type: "inventory",
      kind: "agents",
      project_root: home.scope,
    },
    options,
  );
  check();
  if (
    reply.type !== "inventory" ||
    reply.project_root !== home.scope ||
    !reply.complete ||
    !Array.isArray(reply.agents) ||
    reply.agents.length > 4096 ||
    reply.agents.some(
      (agent) => !isHomeAgent(agent.id) || agent.project_root !== home.scope,
    )
  )
    throw new Error("Machine Home inventory unavailable");
  return reply.agents;
}
