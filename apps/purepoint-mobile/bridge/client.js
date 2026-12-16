// One client connection's requests, the same for this computer's own desktop
// app (loopback) and for a mesh device session (C45): terminals, workspaces,
// browsers, conversations and push through `terminalConnection`, whose daemon
// connections the daemon authorizes, and Point Guard chat in this process,
// gated by `chat()`.
import { terminalOperation } from "./terminals.js";
import { pointGuardOperations } from "./point-guard-acp.js";

const chatLevels = ["off", "read", "send"];
/** Every chat op and the chat access it needs. Anything else never reaches the controller. */
export const chatOperations = new Map([
  ["sync", "read"],
  ["sessions", "read"],
  ["history", "read"],
  ["send", "send"],
  ["stop", "send"],
  ["new", "send"],
  ["resume", "send"],
  ["answer", "send"],
  ...pointGuardOperations,
]);

/**
 * Point Guard has a shell and the `pu` CLI, so sending is full control: it
 * needs Control and Workspace management. Reading needs View or Control. The
 * loopback desktop principal is the owner.
 */
export function chatLevel(identity) {
  if (!identity) return "off";
  if (identity.owner === true) return "send";
  if (identity.terminals === "control" && identity.workspaceManagement === true)
    return "send";
  return ["view", "control"].includes(identity.terminals) ? "read" : "off";
}

export const chatAllowed = (granted, needed) =>
  chatLevels.includes(granted) &&
  chatLevels.indexOf(granted) >= chatLevels.indexOf(needed);

function chatGate(granted, op) {
  const needed = chatOperations.get(op);
  if (!needed) throw new Error("Unsupported bridge operation");
  if (chatAllowed(granted, needed)) return;
  throw new Error(
    granted === "read"
      ? "Point Guard chat is read-only on this device. Sending needs Control and Workspace management (a mesh device: Manage)."
      : "Point Guard chat needs View or Control on this device (a mesh device: the point_guard grant too).",
  );
}

/**
 * The request handler for one connection: `r` → the receipt's data, or a
 * throw for a refused receipt. `chat()` is the chat level now (asked again
 * before and after a chat request, so a downgrade withholds its result);
 * `open()` whether the connection is still open. With no `controller`, chat
 * isn't served here.
 */
export function clientRequests({
  controller,
  pointGuard,
  terminal,
  chat,
  clientId,
  open,
}) {
  const terminalRequestIds = new Set();
  const activeTerminalRequestIds = new Set();
  const terminalRequest = async (r, id) => {
    if (r.version !== 1 || !id || id.length > 128)
      throw new Error("Terminal request version and ID required");
    if (terminalRequestIds.has(id) || activeTerminalRequestIds.has(id))
      throw new Error(
        "Duplicate terminal request; uncertain input is never replayed",
      );
    if (terminalRequestIds.size >= 4096)
      terminalRequestIds.delete(terminalRequestIds.values().next().value);
    terminalRequestIds.add(id);
    activeTerminalRequestIds.add(id);
    try {
      return await terminal.request(r);
    } finally {
      activeTerminalRequestIds.delete(id);
    }
  };
  return async (r, id) => {
    if (terminalOperation(r.op)) return terminalRequest(r, id);
    chatGate(chat(), r.op);
    if (!controller)
      throw new Error("Point Guard isn't running on this computer.");
    const isPointGuard = pointGuardOperations.has(r.op);
    if (isPointGuard && (r.version !== 1 || !id || id.length > 128))
      throw new Error("Point Guard request version and ID required.");
    // Re-read live grants: queued chat actions run only if still permitted.
    const permitted = () => chatAllowed(chat(), chatOperations.get(r.op));
    const configuredAcp = pointGuard?.enabled() ?? false;
    if (isPointGuard && !pointGuard && r.op !== "point_guard_state")
      throw new Error(
        "This host does not support ACP Point Guard. Update PurePoint on this computer.",
      );
    if (!isPointGuard && configuredAcp && r.op !== "sync")
      throw new Error(
        "This host uses ACP Point Guard. Open the new Point Guard chat or update this app.",
      );
    let data;
    if (isPointGuard)
      data = (await pointGuard?.askChat(r, {
        allowed: () => open() && permitted(),
        clientId,
      })) ?? { kind: "native" };
    else if (configuredAcp) data = pointGuard.compatibilitySnapshot();
    else
      data = await controller.request(r, {
        allowed: () => permitted() && !pointGuard?.enabled(),
      });
    // A downgrade during the request withholds results it no longer grants.
    if (!permitted()) throw new Error("Point Guard chat permission changed");
    if (!isPointGuard && configuredAcp !== (pointGuard?.enabled() ?? false))
      throw new Error(
        "Point Guard changed backends. Read the selected conversation again.",
      );
    return data;
  };
}
