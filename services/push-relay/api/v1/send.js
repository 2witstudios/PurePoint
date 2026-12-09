import { send, tokensFor } from "../../lib/handlers.js";
import { route } from "../../lib/vercel.js";

export default route((body, config) =>
  send(body, config, config.apns ? { token: tokensFor(config) } : {}),
);
