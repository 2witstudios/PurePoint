import { createHash, randomBytes, randomUUID } from "node:crypto";
import { access, stat } from "node:fs/promises";
import { constants } from "node:fs";
import path from "node:path";
import { AdminError } from "./admin.js";
import {
  conversationFrameBytes,
  conversationPolling,
  conversationPollNeedsSnapshot,
  conversationRequestBytes,
  fitConversation,
} from "./conversations.js";
import { daemonRequest } from "./daemon.js";

const backends = new Map([
  ["pi", "Pi (ACP)"],
  ["claude", "Claude Code (ACP)"],
  ["custom", "Custom ACP agent"],
]);
const sessionId = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
const digest = (value) =>
  createHash("sha256").update(JSON.stringify(value)).digest("hex");

export const pointGuardOperations = new Map([
  ["point_guard_state", "read"],
  ["point_guard_get", "read"],
  ["point_guard_poll", "read"],
  ["point_guard_attachment_read", "read"],
  ["point_guard_select", "send"],
  ["point_guard_new", "send"],
  ["point_guard_send", "send"],
  ["point_guard_respond", "send"],
  ["point_guard_interrupt", "send"],
  ["point_guard_set_model", "send"],
  ["point_guard_set_mode", "send"],
  ["point_guard_compact", "send"],
  ["point_guard_attach", "send"],
]);

export function validPointGuardBackend(backend) {
  return (
    backend === null ||
    (backend &&
      backends.has(backend.kind) &&
      typeof backend.command === "string" &&
      path.isAbsolute(backend.command) &&
      backend.command.length <= 4096 &&
      !backend.command.includes("\0") &&
      Array.isArray(backend.args) &&
      backend.args.length <= 32 &&
      Buffer.byteLength(JSON.stringify(backend.args)) <= 8192 &&
      backend.args.every(
        (arg) =>
          typeof arg === "string" && arg.length <= 2048 && !arg.includes("\0"),
      ))
  );
}

export function validPointGuardCollections(collections) {
  return (
    collections &&
    !Array.isArray(collections) &&
    typeof collections === "object" &&
    Object.entries(collections).every(
      ([key, entry]) =>
        /^[0-9a-f]{64}$/.test(key) &&
        entry &&
        sessionId.test(entry.selected) &&
        Array.isArray(entry.sessions) &&
        entry.sessions.includes(entry.selected) &&
        entry.sessions.every(
          (id) => typeof id === "string" && sessionId.test(id),
        ),
    )
  );
}

/** One selected session per owner-configured backend and working directory. */
export function pointGuardAcp({
  state,
  cwd,
  socket,
  publishAuthority,
  ask = daemonRequest,
}) {
  const current = () => state.value.pointGuardBackend ?? null;
  const collections = () => state.value.pointGuardCollections ?? {};
  const scopeFor = ({ kind, command, args }) =>
    digest([cwd, kind, command, args]);
  const collectionFor = (backend) => collections()[scopeFor(backend)];
  const summary = () => {
    const backend = current();
    if (!backend) return { kind: "native", cwd };
    const { selected, sessions } = collectionFor(backend);
    return {
      kind: backend.kind,
      label: backends.get(backend.kind),
      cwd,
      session: selected,
      sessions,
    };
  };

  // The authorization closure reads the paired principal and its current grants.
  // Check it when the operation actually gets its turn, after any IO, and before
  // returning data. The client cannot supply a daemon, adapter or project.
  let tail = Promise.resolve();
  let accepting = true;
  const seen = new Set();
  const serialize = (operation) => {
    const result = tail.then(() => {
      state.assertHeld();
      if (!accepting) throw new Error("Point Guard is closing.");
      return operation();
    });
    tail = result.then(
      () => {},
      () => {},
    );
    return result;
  };

  let published;
  const syncAuthority = async () => {
    const backend = current();
    if (!backend) {
      if (published) await publishAuthority(null);
      published = undefined;
      return;
    }
    const { selected, sessions } = collectionFor(backend);
    const scope = scopeFor(backend);
    const identity = digest([scope, selected, sessions]);
    if (published?.identity === identity) return;
    const readToken = randomBytes(32).toString("hex");
    const writeToken = randomBytes(32).toString("hex");
    const hash = (token) =>
      createHash("sha3-256").update(token).digest("base64");
    await publishAuthority({
      read_authorization_hash: hash(readToken),
      write_authorization_hash: hash(writeToken),
      backend_scope: scope,
      selected,
      sessions,
      cwd,
      command: backend.command,
      args: backend.args,
    });
    published = { identity, readToken, writeToken };
  };

  const relay = async (id, request, check) => {
    await syncAuthority();
    check();
    const reading = [
      "conversation_get",
      "conversation_poll",
      "conversation_attachment_read",
    ].includes(request.type);
    const frame = {
      type: "point_guard_conversation",
      authorization: reading ? published.readToken : published.writeToken,
      session: id,
      request,
    };
    if (Buffer.byteLength(JSON.stringify(frame)) > conversationRequestBytes)
      throw new Error(
        "Point Guard requests are too large. Attach files instead.",
      );
    try {
      return await ask(socket, frame, {
        timeout: 10000,
        maxFrameBytes: conversationFrameBytes,
      });
    } catch (error) {
      if (error.daemonCode === "PARSE_ERROR")
        throw new Error("Update the host daemon to use ACP Point Guard.", {
          cause: error,
        });
      if (["ENOENT", "ECONNREFUSED"].includes(error.code))
        throw new Error(
          "The local PurePoint daemon is unavailable. Open PurePoint on the paired computer.",
          { cause: error },
        );
      throw error;
    }
  };

  const checkIdle = async (backend, allowed) => {
    if (!backend) return; // The owner configuration route holds the native controller fence.
    const id = collectionFor(backend).selected;
    const { snapshot } = await relay(
      id,
      {
        type: "conversation_get",
        agent_id: id,
        limit: 1,
        queue_preview: true,
      },
      allowed,
    );
    allowed();
    if (
      !snapshot ||
      snapshot.requests.length ||
      ["running", "starting"].includes(snapshot.turn?.status)
    )
      throw new Error(
        "Finish or stop the selected Point Guard turn before switching.",
      );
  };

  const configure = ({ kind, command, args = [] }) =>
    serialize(async () => {
      const backend = kind === "native" ? null : { kind, command, args };
      if (!validPointGuardBackend(backend))
        throw new AdminError(
          "backend",
          "Choose an absolute ACP adapter path and one argument per line.",
        );
      try {
        if (backend) {
          await access(command, constants.X_OK);
          if (!(await stat(command)).isFile())
            throw new Error("The path is a directory.");
        }
        if (digest(backend) === digest(current()))
          return { ...summary(), backend };
        await checkIdle(current(), () => {});
        const old = collections();
        let next = old;
        if (backend && !collectionFor(backend)) {
          const id = randomUUID();
          next = {
            ...old,
            [scopeFor(backend)]: { selected: id, sessions: [id] },
          };
        }
        await state.save({
          pointGuardBackend: backend,
          pointGuardCollections: next,
        });
        await syncAuthority();
        return { ...summary(), backend };
      } catch (error) {
        if (["ENOENT", "EACCES"].includes(error.code))
          throw new AdminError(
            "backend",
            "The ACP adapter is missing or cannot be started. Install it on this computer and choose its executable.",
          );
        throw new AdminError("backend", error.message);
      }
    });

  const askChat = (r, { allowed, clientId }) =>
    serialize(async () => {
      const check = () => {
        state.assertHeld();
        if (!allowed()) throw new Error("Point Guard chat permission changed.");
      };
      check();
      if (pointGuardOperations.get(r.op) === "send") {
        const key = `${clientId}:${r.id}`;
        if (seen.has(key))
          throw new Error(
            "Request already received. Inspect history before sending again.",
          );
        seen.add(key);
        if (seen.size > 4096) seen.delete(seen.values().next().value);
      }
      const backend = current();
      if (r.op === "point_guard_state") return summary();
      if (!backend)
        throw new Error(
          "Native Pi is selected. Open Point Guard again to refresh.",
        );
      const collection = collectionFor(backend);
      const selectedId = collection.selected;
      if (r.session !== selectedId)
        throw new Error(
          "Point Guard changed conversations. Open the selected conversation before continuing.",
        );

      if (r.op === "point_guard_new" || r.op === "point_guard_select") {
        const selected = r.op === "point_guard_new" ? randomUUID() : r.selected;
        if (
          r.op === "point_guard_select" &&
          !collection.sessions.includes(selected)
        )
          throw new Error(
            "Point Guard conversation not found for the selected backend and folder.",
          );
        if (selected === selectedId) return summary();
        await checkIdle(backend, check);
        const sessions =
          r.op === "point_guard_new"
            ? [selected, ...collection.sessions]
            : collection.sessions;
        await state.save({
          pointGuardCollections: {
            ...collections(),
            [scopeFor(backend)]: { selected, sessions },
          },
        });
        await syncAuthority();
        check();
        return summary();
      }

      const history = r.history;
      if (
        history !== undefined &&
        (pointGuardOperations.get(r.op) !== "read" ||
          !collection.sessions.includes(history))
      )
        throw new Error("That Point Guard conversation is unavailable.");
      const id = history ?? selectedId;
      const request = {
        type: r.op.replace("point_guard_", "conversation_"),
        agent_id: id,
      };
      switch (r.op) {
        case "point_guard_get":
        case "point_guard_poll":
          request.queue_preview = true;
          request.limit = Number.isSafeInteger(r.limit)
            ? Math.min(Math.max(r.limit, 1), 400)
            : conversationPolling.itemLimit;
          if (r.op === "point_guard_poll")
            request.after_revision = r.after_revision;
          else if (r.before_item_id !== undefined)
            request.before_item_id = r.before_item_id;
          break;
        case "point_guard_send":
          request.text = r.text;
          if (r.expected_session_id !== undefined)
            request.expected_session_id = r.expected_session_id;
          request.attachments = r.attachments ?? [];
          request.mentions = r.mentions ?? [];
          break;
        case "point_guard_respond":
          request.request_id = r.request_id;
          request.decision = r.decision;
          break;
        case "point_guard_set_model":
          request.model = r.model;
          break;
        case "point_guard_set_mode":
          request.mode = r.mode;
          break;
        case "point_guard_attachment_read":
          request.item_id = r.item_id;
          request.attachment_index = r.attachment_index;
          request.offset = r.offset;
          break;
        case "point_guard_attach":
          if (
            typeof r.uploadId !== "string" ||
            !/^[A-Za-z0-9_-]{1,64}$/.test(r.uploadId)
          )
            throw new Error("Invalid Point Guard upload ID.");
          Object.assign(request, {
            type: "attach_file",
            upload_id: `pg-${id}-${digest([clientId, r.uploadId]).slice(0, 20)}`,
            name: r.name,
            offset: r.offset,
            done: r.done,
            data_base64: r.data,
          });
          break;
      }
      let response;
      const reading =
        request.type === "conversation_get" ||
        request.type === "conversation_poll";
      try {
        response = await relay(id, request, check);
        check();
      } catch (error) {
        check();
        if (!reading || !error.frameTooLarge) throw error;
      }
      if (!response || conversationPollNeedsSnapshot(response)) {
        for (
          let limit = request.limit;
          ;
          limit = Math.max(1, Math.floor(limit / 4))
        ) {
          try {
            response = await relay(
              id,
              {
                type: "conversation_get",
                agent_id: id,
                limit,
                before_item_id: request.before_item_id,
                queue_preview: true,
              },
              check,
            );
            check();
            break;
          } catch (error) {
            check();
            if (!error.frameTooLarge || limit === 1) throw error;
          }
        }
      }
      return response.type === "conversation"
        ? fitConversation(response)
        : response;
    });

  return {
    compatibilitySnapshot() {
      const selected = summary();
      return {
        type: "snapshot",
        version: 1,
        epoch: `acp-${selected.session}`,
        revision: 0,
        sessionId: selected.session,
        title: "Point Guard",
        busy: false,
        messages: [],
        tools: [],
        queue: [],
        dialogs: [],
        notices: [],
        error:
          "This host uses ACP Point Guard. Update the client if the chat does not appear.",
      };
    },
    askChat,
    configure,
    configuration: () => ({ ...summary(), backend: current() }),
    enabled: () => current() !== null,
    async prepare() {
      const backend = current();
      if (backend && !collectionFor(backend)) {
        const id = randomUUID();
        await state.save({
          pointGuardCollections: {
            ...collections(),
            [scopeFor(backend)]: { selected: id, sessions: [id] },
          },
        });
      }
      await syncAuthority();
    },
    async close() {
      accepting = false;
      await tail;
      if (published && state.held !== false) await publishAuthority(null);
    },
  };
}
