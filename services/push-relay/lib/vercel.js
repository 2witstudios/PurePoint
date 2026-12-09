// Adapts a handler from handlers.js to a Vercel Node.js function.
import { configFrom } from "./handlers.js";

export function route(operation) {
  return async function handler(req, res) {
    res.setHeader("cache-control", "no-store");
    if (req.method !== "POST") {
      res.setHeader("allow", "POST");
      return res.status(405).json({ error: "method_not_allowed" });
    }
    let body = req.body;
    if (typeof body === "string") {
      try {
        body = JSON.parse(body);
      } catch {
        body = null;
      }
    }
    const { status, json } = await operation(body, configFrom(process.env));
    return res.status(status).json(json);
  };
}
