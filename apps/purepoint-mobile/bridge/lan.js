import os from "node:os";
import { hostClass, endpointURL, orderEndpoints } from "./endpoints.js";

/** Virtual bridges for containers and VMs are not the network a phone is on. */
const VIRTUAL = /^(?:docker|br-|veth|virbr|vmnet|vboxnet|cni|flannel|podman|vEthernet)/i;
const RECHECK = 10000;

/**
 * Private-network IPv4 addresses (RFC1918) held by live, non-loopback,
 * non-virtual interfaces, in interface order. Tailnet, link-local and public
 * addresses are never LAN endpoints. IPv6 unique-local addresses pass the
 * address rule but are not discovered (D13): hosts hold several, temporary
 * ones rotate, and a phone on the same Wi-Fi always has IPv4.
 */
export function lanAddresses(interfaces = os.networkInterfaces()) {
  const found = [];
  for (const [name, entries] of Object.entries(interfaces)) {
    if (VIRTUAL.test(name)) continue;
    for (const entry of entries ?? [])
      if (
        !entry.internal &&
        String(entry.family).replace("IPv", "") === "4" &&
        hostClass(entry.address) === "private"
      )
        found.push(entry.address);
  }
  return [...new Set(found)];
}

/** The `.local` Bonjour name, only when it passes the address rule. */
export function localName(raw) {
  if (typeof raw !== "string" || !raw) return null;
  const name = raw.toLowerCase().endsWith(".local") ? raw : `${raw}.local`;
  return hostClass(name) === "local" ? name.toLowerCase() : null;
}

/**
 * A set of explicit listeners, one per address, on one port (LANP-2). Each
 * address is bound on its own (never `0.0.0.0`). `addresses()` is re-read
 * every `recheck` ms: new addresses are bound, gone ones closed, failed ones
 * retried. Endpoints list only addresses that are actually listening.
 */
export async function startListenerSet({
  listen,
  port,
  addresses,
  allowPeer,
  name = null,
  recheck = RECHECK,
  setTimer = setTimeout,
  clearTimer = clearTimeout,
}) {
  const bound = new Map(); // host -> server
  const failed = new Map(); // host -> code
  let stopped = false;
  let timer = null;
  let running = Promise.resolve();
  let order = [];

  const tick = async () => {
    let wanted;
    try {
      wanted = [...new Set(addresses())];
    } catch {
      wanted = [];
    }
    if (stopped) return;
    order = wanted;
    for (const [host, server] of [...bound])
      if (!wanted.includes(host)) {
        bound.delete(host);
        await server.shutdown().catch(() => {});
      }
    for (const host of [...failed.keys()])
      if (!wanted.includes(host)) failed.delete(host);
    for (const host of wanted) {
      if (bound.has(host) || stopped) continue;
      try {
        bound.set(host, await listen(host, allowPeer));
        failed.delete(host);
      } catch (error) {
        failed.set(host, typeof error?.code === "string" ? error.code : "bind_failed");
      }
    }
  };
  const schedule = () => {
    if (stopped) return;
    timer = setTimer(run, recheck);
    timer?.unref?.();
  };
  const run = () => {
    running = running.then(tick).catch(() => {}).then(schedule);
    return running;
  };
  await run();

  const endpoints = () => {
    // In the order `addresses()` gives them, not the order binds happened to succeed.
    const urls = order.filter((host) => bound.has(host)).map((host) => endpointURL(host, port));
    if (name && urls.some((url) => hostClass(new URL(url).hostname.replace(/^\[|\]$/g, "")) === "private"))
      urls.unshift(endpointURL(name, port));
    return orderEndpoints(urls);
  };
  return {
    endpoints,
    addresses: () => [...bound.keys()],
    status: () => ({
      listening: [...bound.keys()],
      ...(failed.size
        ? { failed: [...failed].map(([host, code]) => ({ host, code })) }
        : {}),
    }),
    refresh: () => {
      clearTimer(timer);
      return run();
    },
    shutdown: async () => {
      stopped = true;
      clearTimer(timer);
      await running.catch(() => {});
      for (const [host, server] of [...bound]) {
        bound.delete(host);
        await server.shutdown().catch(() => {});
      }
    },
  };
}
