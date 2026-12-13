import { register } from "../../lib/handlers.js";
import { route } from "../../lib/vercel.js";

export default route(async (body, config) => register(body, config));
