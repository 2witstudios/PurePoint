export function validateImages(images) {
  if (images === undefined) return [];
  if (!Array.isArray(images) || images.length > 4)
    throw new Error("Attach at most four images.");
  let size = 0;
  return images.map((image) => {
    if (
      !image ||
      image.type !== "image" ||
      typeof image.data !== "string" ||
      image.data.length > 700000 ||
      !/^[A-Za-z0-9+/]+={0,2}$/.test(image.data)
    )
      throw new Error("Invalid image attachment.");
    const bytes = Buffer.from(image.data, "base64");
    size += bytes.length;
    if (bytes.toString("base64") !== image.data || size > 512 * 1024)
      throw new Error("Images exceed the 512 KiB attachment limit.");
    const png = bytes
      .subarray(0, 8)
      .equals(Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]));
    const jpeg = bytes[0] === 255 && bytes[1] === 216 && bytes[2] === 255;
    const gif = ["GIF87a", "GIF89a"].includes(bytes.subarray(0, 6).toString());
    const webp =
      bytes.subarray(0, 4).toString() === "RIFF" &&
      bytes.subarray(8, 12).toString() === "WEBP";
    const formats = {
      "image/png": png,
      "image/jpeg": jpeg,
      "image/gif": gif,
      "image/webp": webp,
    };
    if (!Object.hasOwn(formats, image.mimeType) || !formats[image.mimeType])
      throw new Error("Unsupported or invalid image format.");
    return { type: "image", mimeType: image.mimeType, data: image.data };
  });
}

/** Raw bytes per upload chunk. Base64 stays under the daemon connection's 256 KiB write backlog. */
export const attachChunkBytes = 128 * 1024;

/**
 * One chunk of a phone upload relayed to the agent's machine (daemon
 * `attach_file`). The last chunk returns the path the daemon stored it at,
 * which the phone types into a terminal or lists in `conversation_send.attachments`.
 * Nothing here writes to an agent.
 */
export async function relayAttachmentChunk(
  r,
  { daemons, daemonRequest, signal, check, machine = undefined },
) {
  if (
    typeof r.machine !== "string" ||
    typeof r.agentId !== "string" ||
    !/^[A-Za-z0-9_-]{1,128}$/.test(r.agentId) ||
    typeof r.uploadId !== "string" ||
    !/^[A-Za-z0-9_-]{1,64}$/.test(r.uploadId) ||
    typeof r.name !== "string" ||
    !r.name.trim() ||
    Buffer.byteLength(r.name) > 200 ||
    !Number.isSafeInteger(r.offset) ||
    r.offset < 0 ||
    typeof r.done !== "boolean" ||
    typeof r.data !== "string"
  )
    throw new Error(
      "Attachment requires machine, agent, upload, name, offset, data and done",
    );
  const bytes = Buffer.from(r.data, "base64");
  if (
    bytes.length > attachChunkBytes ||
    bytes.toString("base64") !== r.data ||
    (!bytes.length && !r.done)
  )
    throw new Error(
      `Attachment chunks are canonical base64 up to ${attachChunkBytes} bytes`,
    );
  machine ??= await daemons.resolve(r.machine);
  check();
  if (r.offset === 0) {
    const { inventory } = await daemons.inspect(machine, { signal });
    check();
    if (!inventory.agents.some((a) => a.id === r.agentId))
      throw new Error("Agent not found");
  }
  const reply = await daemonRequest(
    machine.socket,
    {
      type: "attach_file",
      upload_id: r.uploadId,
      name: r.name,
      offset: r.offset,
      data_base64: r.data,
      done: r.done,
    },
    { signal, timeout: 15000 },
  );
  check();
  if (reply.type !== "attach_file_result")
    throw new Error("Agent daemon does not support attachments");
  return { received: reply.received, path: reply.path ?? null };
}
