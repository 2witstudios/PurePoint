import { randomUUID } from "node:crypto";
import { connectDaemon } from "./daemon.js";
import { registeredAvailableProject } from "./workspace.js";

// Browser streams: the phone watches, and with Control drives, one tab of a project's
// headless browser on the agent's computer. Each stream wraps one daemon `browser_attach`
// (BROWSER-002, -014) as fixed operations; nothing is passed through to the daemon.
//
//   browser.open {machine, projectId, tabId} → {streamId, tab}        View or Control
//   browser.ack {streamId, seq}                                          View or Control
//   browser.input | resize | control | navigate | history {streamId, …}  Control
//   browser.close {streamId} → {}
// Events, to the owning socket only:
//   browser.frame {streamId, seq, data, width, height}
//   browser.state {streamId, tab}, browser.error {streamId, code, message},
//   browser.closed {streamId, reason}

export const browserOperations = Object.freeze([
  "browser.open",
  "browser.ack",
  "browser.input",
  "browser.resize",
  "browser.control",
  "browser.navigate",
  "browser.history",
  "browser.close",
]);
const driveOperations = new Set([
  "browser.input",
  "browser.resize",
  "browser.control",
  "browser.navigate",
  "browser.history",
]);
export const browserOperation = (op) => browserOperations.includes(op);
export const browserDrives = (op) => driveOperations.has(op);

const maxStreams = 4;
// A daemon frame is a base64 JPEG of the page; far below this in practice.
const maxFrameBytes = 8 * 1024 * 1024;
const maxTextBytes = 64 * 1024;

const identifier = (value) =>
  typeof value === "string" && /^[A-Za-z0-9_-]{1,128}$/.test(value);
const tabIdentifier = (value) =>
  typeof value === "string" && /^[A-Za-z0-9_.:-]{1,128}$/.test(value);
const bounded = (value, max) =>
  typeof value === "string" &&
  value.length > 0 &&
  Buffer.byteLength(value) <= max;
const finite = (value) => typeof value === "number" && Number.isFinite(value);
const integerIn = (value, min, max) =>
  Number.isInteger(value) && value >= min && value <= max;
const seqValue = (value) => Number.isSafeInteger(value) && value >= 0;

/** The daemon's tab object, keeping only the fields a viewer draws. */
function tabState(tab) {
  if (!tab || typeof tab !== "object" || !tabIdentifier(tab.tab_id))
    throw new Error("Invalid browser tab");
  return {
    tab_id: tab.tab_id,
    url: typeof tab.url === "string" ? tab.url : "",
    title: typeof tab.title === "string" ? tab.title : "",
    loading: tab.loading === true,
    driver: tab.driver === "human" ? "human" : "agent",
    can_go_back: tab.can_go_back === true,
    can_go_forward: tab.can_go_forward === true,
    width: Number.isInteger(tab.width) ? tab.width : 0,
    height: Number.isInteger(tab.height) ? tab.height : 0,
    // The site whose passkey request the headless browser refused; the phone explains it.
    ...(bounded(tab.passkey_refused, 253)
      ? { passkey_refused: tab.passkey_refused }
      : {}),
  };
}

/** Rebuilds a viewer input event from known fields only, bounded (BrowserInputEvent). */
export function browserInputEvent(event) {
  const modifiers = event?.modifiers ?? 0;
  if (!event || typeof event !== "object" || !integerIn(modifiers, 0, 15))
    throw new Error("Invalid browser input");
  const point = (x, y) => {
    if (
      !finite(x) ||
      !finite(y) ||
      Math.abs(x) > 100000 ||
      Math.abs(y) > 100000
    )
      throw new Error("Invalid browser input");
  };
  switch (event.kind) {
    case "mouse": {
      const button = event.button ?? "none";
      const clickCount = event.click_count ?? 0;
      if (
        !["down", "up", "move"].includes(event.action) ||
        !["none", "left", "middle", "right"].includes(button) ||
        !integerIn(clickCount, 0, 3)
      )
        throw new Error("Invalid browser input");
      point(event.x, event.y);
      return {
        kind: "mouse",
        action: event.action,
        x: event.x,
        y: event.y,
        button,
        click_count: clickCount,
        modifiers,
      };
    }
    case "wheel":
      point(event.x, event.y);
      point(event.dx, event.dy);
      return {
        kind: "wheel",
        x: event.x,
        y: event.y,
        dx: event.dx,
        dy: event.dy,
        modifiers,
      };
    case "key": {
      if (
        !["down", "up"].includes(event.action) ||
        !bounded(event.key, 64) ||
        (event.code != null && !bounded(event.code, 64)) ||
        (event.text != null && !bounded(event.text, 64))
      )
        throw new Error("Invalid browser input");
      return {
        kind: "key",
        action: event.action,
        key: event.key,
        ...(event.code == null ? {} : { code: event.code }),
        ...(event.text == null ? {} : { text: event.text }),
        modifiers,
      };
    }
    case "text":
      if (!bounded(event.text, maxTextBytes))
        throw new Error("Browser text requires 1–65536 UTF-8 bytes");
      return { kind: "text", text: event.text };
    default:
      throw new Error("Invalid browser input");
  }
}

/** Only web pages: a phone never points the agent's browser at the computer's files. */
function webAddress(url) {
  if (!bounded(url, 8192)) throw new Error("Browser address required");
  let parsed;
  try {
    parsed = new URL(url);
  } catch {
    throw new Error("Browser address must be a full http or https URL");
  }
  if (!["http:", "https:"].includes(parsed.protocol) && url !== "about:blank")
    throw new Error("Browser address must be a full http or https URL");
  return url;
}

/**
 * Browser streams for one authenticated WebSocket. The terminal connection gates each
 * request (View watches, Control drives) and calls `changed` on a permission change.
 */
export function browserConnection({
  ws,
  permission,
  daemons,
  send,
  registered = registeredAvailableProject,
}) {
  const streams = new Map();
  const closedStreams = new Set();

  const daemonSend = (stream, op) => {
    stream.attach?.send({
      type: "browser",
      project_root: stream.projectId,
      op,
    });
  };
  /** Gives a tab this socket took back to agents (D3: on downgrade, never on disconnect). */
  const handBack = (stream) => {
    if (!stream.drivingHuman) return;
    stream.drivingHuman = false;
    try {
      daemonSend(stream, { action: "control", driver: "agent" });
    } catch {
      // The daemon hands a tab back itself when its last viewer leaves.
    }
  };
  const closeStream = (stream, reason, notify = true) => {
    if (!streams.delete(stream.id)) return;
    if (closedStreams.size >= 1024)
      closedStreams.delete(closedStreams.values().next().value);
    closedStreams.add(stream.id);
    const attach = stream.attach;
    stream.attach = null;
    stream.pending = null;
    attach?.close();
    stream.opened?.reject(new Error(reason));
    if (notify) send({ type: "browser.closed", streamId: stream.id, reason });
  };

  // Frames go out one at a time. The daemon keeps at most two unacknowledged, and the
  // bridge relays an ack only once the frame's WebSocket send has completed, so a slow
  // phone link paces the daemon end to end: frames are dropped there, never queued here.
  const pump = (stream) => {
    if (!streams.has(stream.id) || stream.sending || !stream.pending) return;
    if (ws.readyState !== 1)
      return closeStream(stream, "Connection closed", false);
    const frame = stream.pending;
    stream.pending = null;
    stream.sending = frame.seq;
    stream.forwarded = Math.max(stream.forwarded, frame.seq);
    ws.send(
      JSON.stringify({
        type: "browser.frame",
        streamId: stream.id,
        seq: frame.seq,
        data: frame.data,
        width: frame.width,
        height: frame.height,
      }),
      (error) => {
        stream.sending = null;
        if (error) return closeStream(stream, "Connection closed", false);
        stream.completed = Math.max(stream.completed, frame.seq);
        if (stream.heldAck != null && stream.heldAck <= stream.completed) {
          const seq = stream.heldAck;
          stream.heldAck = null;
          relayAck(stream, seq);
        }
        pump(stream);
      },
    );
  };
  const relayAck = (stream, seq) => {
    try {
      daemonSend(stream, { action: "frame_ack", seq });
    } catch {
      closeStream(stream, "Browser connection lost");
    }
  };
  const onFrame = (stream, frame) => {
    if (
      !seqValue(frame.seq) ||
      typeof frame.data !== "string" ||
      frame.data.length > maxFrameBytes ||
      !finite(frame.width) ||
      !finite(frame.height)
    )
      throw new Error("Invalid browser frame");
    // A newer frame replaces one still waiting: ack the replaced one so the daemon's
    // two-frame window keeps moving.
    if (stream.pending) relayAck(stream, stream.pending.seq);
    stream.pending = frame;
    pump(stream);
  };

  const open = async (r, signal, check) => {
    if (
      !identifier(r.machine) ||
      !bounded(r.projectId, 4096) ||
      !tabIdentifier(r.tabId)
    )
      throw new Error(
        "Exact machine, registered project and browser tab required",
      );
    if (streams.size >= maxStreams) throw new Error("Too many open browsers");
    const machine = await daemons.resolve(r.machine);
    check();
    if (!(await registered(machine, r.projectId, { signal })))
      throw new Error("Registered available project required");
    check();
    const stream = {
      id: randomUUID(),
      projectId: r.projectId,
      tabId: r.tabId,
      attach: null,
      pending: null,
      sending: null,
      forwarded: -1,
      completed: -1,
      heldAck: null,
      drivingHuman: false,
      opened: null,
    };
    const attached = new Promise((resolve, reject) => {
      stream.opened = { resolve, reject };
    });
    attached.catch(() => {});
    streams.set(stream.id, stream);
    const connection = connectDaemon(machine.socket, {
      maxFrameBytes: maxFrameBytes + 64 * 1024,
      onFrame(frame) {
        if (stream.attach !== connection) return;
        switch (frame.type) {
          case "browser_attached": {
            connection.streaming();
            const tab = tabState(frame.tab);
            stream.opened?.resolve(tab);
            stream.opened = null;
            return;
          }
          case "browser_frame":
            return onFrame(stream, frame);
          case "browser_tab_state": {
            const tab = tabState(frame.tab);
            // Someone else handed it back: this socket no longer holds it.
            if (tab.driver !== "human") stream.drivingHuman = false;
            send({ type: "browser.state", streamId: stream.id, tab });
            return;
          }
          case "browser_tab_closed":
            return closeStream(stream, "Browser tab closed");
          case "error": {
            const message =
              typeof frame.message === "string"
                ? frame.message
                : "Browser error";
            if (stream.opened) return closeStream(stream, message, false);
            send({
              type: "browser.error",
              streamId: stream.id,
              code:
                typeof frame.code === "string" ? frame.code : "BROWSER_ERROR",
              message,
            });
            return;
          }
          default:
            // Answers to control, navigate and history: the tab state that follows
            // carries their result.
            return;
        }
      },
      onClose(error) {
        if (stream.attach !== connection || !streams.has(stream.id)) return;
        closeStream(
          stream,
          stream.opened
            ? (error?.message ?? "Browser unavailable")
            : "Browser connection lost",
          !stream.opened,
        );
      },
    });
    stream.attach = connection;
    connection.send({
      type: "browser_attach",
      project_root: r.projectId,
      tab_id: r.tabId,
    });
    let tab;
    try {
      tab = await attached;
      check();
    } catch (error) {
      closeStream(stream, error.message, false);
      if (/unknown variant|parse/i.test(error.message))
        throw new Error(
          "Update PurePoint on that computer to view its browser",
        );
      throw error;
    }
    return { streamId: stream.id, tab };
  };

  const request = async (r, signal, check) => {
    if (r.op === "browser.open") return open(r, signal, check);
    if (r.op === "browser.close" && closedStreams.has(r.streamId)) return {};
    const stream = streams.get(r.streamId);
    if (!stream) throw new Error("Unknown browser stream for this connection");
    if (!stream.attach) throw new Error("Browser stream is not ready");
    switch (r.op) {
      case "browser.close":
        closeStream(stream, "Closed by viewer", false);
        return {};
      case "browser.ack":
        if (!seqValue(r.seq) || r.seq > stream.forwarded)
          throw new Error("Unknown browser frame");
        if (r.seq <= stream.completed) relayAck(stream, r.seq);
        else stream.heldAck = Math.max(stream.heldAck ?? -1, r.seq);
        return {};
      case "browser.input":
        daemonSend(stream, {
          action: "input",
          event: browserInputEvent(r.event),
        });
        return {};
      case "browser.resize":
        if (
          !integerIn(r.width, 200, 4000) ||
          !integerIn(r.height, 200, 4000) ||
          !finite(r.scale) ||
          r.scale < 1 ||
          r.scale > 3
        )
          throw new Error(
            "Browser size requires 200–4000 CSS pixels and scale 1–3",
          );
        daemonSend(stream, {
          action: "resize",
          width: r.width,
          height: r.height,
          scale: r.scale,
        });
        return {};
      case "browser.control":
        if (!["human", "agent"].includes(r.driver))
          throw new Error("Driver must be human or agent");
        daemonSend(stream, { action: "control", driver: r.driver });
        stream.drivingHuman = r.driver === "human";
        return {};
      case "browser.navigate":
        daemonSend(stream, { action: "navigate", url: webAddress(r.url) });
        return {};
      case "browser.history":
        if (!["back", "forward", "reload"].includes(r.direction))
          throw new Error("History direction must be back, forward or reload");
        daemonSend(stream, { action: "history", direction: r.direction });
        return {};
      default:
        throw new Error("Unsupported browser operation");
    }
  };

  return {
    request,
    /** A permission change: hand back what this socket drives, then fence or close. */
    changed() {
      const current = permission();
      for (const stream of [...streams.values()]) {
        if (current !== "control") handBack(stream);
        if (current === "off")
          closeStream(stream, "Terminal permission removed");
      }
    },
    dispose() {
      for (const stream of [...streams.values()])
        closeStream(stream, "Connection closed", false);
    },
  };
}
