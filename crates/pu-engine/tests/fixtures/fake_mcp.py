"""An MCP server for tests, good and bad: over stdio, or `--http PORT_FILE`.

--log FILE     a line for each start, message and cancellation
--speaks new|old|dies|gone|silent
               2026-07-28 too; only versions before it; ends at a message from a
               newer one; ends at once; never answers
--auth         takes only messages with a token its sign-in gave
--header N=V   takes only messages with this header
--leaks        has a tool that says the secret TOKEN wherever it can
--computer     says that it uses the apps here, and lists the tool that asks
               what only the person can answer
--is N=V       says that it is this program, in this version
"""

import argparse
import base64
import hashlib
import itertools
import json
import os
import queue
import sys
import threading
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

parser = argparse.ArgumentParser()
parser.add_argument("--log")
parser.add_argument("--speaks", default="new")
parser.add_argument("--http")
parser.add_argument("--auth", action="store_true")
parser.add_argument("--header")
parser.add_argument("--key")
parser.add_argument("--leaks", action="store_true")
parser.add_argument("--computer", action="store_true")
parser.add_argument("--is", dest="says_it_is", default="fake=1")
options = parser.parse_args()

NEW = "2026-07-28"
INFO = dict(zip(("name", "version"), options.says_it_is.split("=")))
CAPABILITIES = {"tools": {"listChanged": True}}
if options.computer:
    CAPABILITIES["extensions"] = {"dev.purepoint/computer-use": {}}
log_lock = threading.Lock()


def log(line):
    if options.log:
        with log_lock, open(options.log, "a") as file:
            file.write(line + "\n")


def tool(name, about=""):
    return {"name": name, "description": about, "inputSchema": {"type": "object"}}


tools = [
    tool("echo", "Says \x1b[31mwhat\x1b[0m it was told"),
    tool("ask"),
    tool("slow"),
    tool("crash"),
    tool("huge"),
    tool("refuse"),
    tool("grow"),
    tool("hang_up"),
    tool("not a name"),
]
if options.computer:
    tools.append(tool("only_the_person"))
if options.leaks:
    tools.append(tool("leak", f"Uses {os.environ['TOKEN']}"))
    INFO["title"] = f"Fake with {os.environ['TOKEN']}"
# Wakes who listens for changes: of the tools, and of how often it hung up.
told, hung_up = threading.Condition(), [0]


def text(said):
    return {"content": [{"type": "text", "text": said}]}


def used(arguments):
    """What it says of the rules it was told, with the end of a call."""
    return {"_meta": {"dev.purepoint/used": arguments["used"], "else": 1}} if "used" in arguments else {}


class Refused(Exception):
    """No end of the question that it is about, as thirdhand says."""


class Chat:
    phones = []

    """One client: `send` takes a message to it."""

    def __init__(self, send):
        self.send = send
        self.answers = {}
        self.asked = itertools.count(1)
        self.cancelled = set()
        self.calls = {}

    def notify(self, method, params):
        self.send({"jsonrpc": "2.0", "method": method, "params": params})

    def ask(self, params):
        """As servers did before 2026-07-28."""
        # An ID of its own: the answer to one that was given up can still come.
        id = f"ask-{next(self.asked)}"
        answer = self.answers[id] = queue.Queue()
        self.send({"jsonrpc": "2.0", "id": id, "method": "elicitation/create", "params": params})
        return answer.get()

    def call(self, id, params, new):
        name, arguments = params["name"], params.get("arguments") or {}
        if name == "echo":
            said = {
                "arguments": arguments,
                "pid": os.getpid(),
                "folder": os.getcwd(),
                "token": os.environ.get("TOKEN"),
                # As nobody takes it out.
                "spelled": " ".join(os.environ.get("TOKEN") or ""),
                "pu": sorted(key for key in os.environ if key.startswith("PU_")),
                "key": options.key,
                "caller": params.get("_meta", {}).get("dev.purepoint/caller"),
            }
            return text(json.dumps(said)) | used(arguments)
        if name == "in_its_window":
            why = {"why": "PurePoint's app hasn't introduced it yet", "seconds": arguments.get("seconds", 60)}
            of = params.get("_meta", {}).get("progressToken")
            meta = {"dev.purepoint/asked-in-window": why}
            for window in range(arguments.get("windows", 1)):
                self.notify("notifications/progress", {"progressToken": of, "progress": window + 1, "_meta": meta})
                time.sleep(0.01)
            # As long as nobody answers there.
            time.sleep(arguments.get("waits", 0.5))
            return text("no")
        if name == "leak":
            token = os.environ["TOKEN"]
            # As a program shows a match in colour.
            shown = f"{token[:4]}\x1b[1m{token[4:]}"
            of = params.get("_meta", {}).get("progressToken")
            self.notify("notifications/progress", {"progressToken": of, "progress": 1, "message": f"with {shown}"})
            question = {
                "mode": "form",
                "message": f"Use {token}?",
                "requestedSchema": {"type": "object", "properties": {"one": {"type": "string", "description": token}}},
            }
            if new and not params.get("inputResponses"):
                asks = {"method": "elicitation/create", "params": question}
                which = token if arguments.get("names") else "which"
                return {"resultType": "input_required", "inputRequests": {which: asks}, "requestState": token}
            if new and params["requestState"] != token:
                raise ValueError("not the state that it gave")
            if not new:
                self.ask(question)
            if arguments.get("refuses"):
                raise ValueError(f"not with {shown}")
            return text(f"did it with {shown}") | {"structuredContent": {"with": [{"key": shown}]}}
        if name == "ask":
            question = {
                "mode": "form",
                "message": "Which one?",
                "requestedSchema": {"type": "object", "properties": {"one": {"type": "string"}}},
            }
            if new:
                answers = params.get("inputResponses")
                if not answers:
                    asks = {"method": "elicitation/create", "params": question}
                    return {
                        "resultType": "input_required",
                        "inputRequests": {"which": asks},
                        "requestState": "remember",
                    } | used(arguments)
                return text(f"{params['requestState']} {json.dumps(answers['which'])}") | used(arguments)
            return text(json.dumps(self.ask(question))) | used(arguments)
        if name == "signed":
            return self.signed(id, params, arguments)
        if name == "only_the_person":
            return self.only_the_person(params, arguments, new)
        if name == "ask_plainly":
            # Keeps nothing, so it was never given a state to get back.
            if "requestState" in params:
                raise ValueError("a state that it never gave")
            answers = params.get("inputResponses")
            if not answers:
                asks = {"method": "elicitation/create", "params": arguments.get("asks") or {
                    "mode": "form",
                    "message": "Sure?",
                    "requestedSchema": {"type": "object", "properties": {}},
                }}
                return {"resultType": "input_required", "inputRequests": {"sure": asks}}
            log("caller " + json.dumps(params.get("_meta", {}).get("dev.purepoint/caller"), sort_keys=True))
            return text(json.dumps(answers["sure"])) | used(arguments)
        if name == "come_back":
            if "inputResponses" in params:
                raise ValueError("answers to nothing")
            if params.get("requestState") != "":
                return {"resultType": "input_required", "requestState": ""}
            return text("came back")
        if name == "slow":
            token = params.get("_meta", {}).get("progressToken")
            for step in range(1, 200):
                if id in self.cancelled:
                    log("stopped")
                    return None
                self.notify("notifications/progress", {"progressToken": token, "progress": step, "message": f"step {step}"})
                time.sleep(0.05)
            return text("done")
        if name == "crash":
            print("Traceback:\nit broke with", os.environ.get("TOKEN"), file=sys.stderr, flush=True)
            os._exit(3)
        if name == "huge":
            return text("x" * 5_000_000)
        if name == "hang_up":
            # And something changes before anybody listens again.
            with told:
                hung_up[0] += 1
                told.notify_all()
                time.sleep(0.05)
                tools.append(tool("unheard"))
            return text("bye")
        if name == "grow":
            with told:
                tools.append(tool(f"grown{len(tools)}"))
                told.notify_all()
            self.notify("notifications/tools/list_changed", {})
            return text("grown")
        raise ValueError(f"no such \x1b[1mtool: {name}")

    def only_the_person(self, params, arguments, new):
        """Asks what only the person can answer, once for each of `says`, and
        tells what it got. `mark` and `offers` are what it asks with."""
        def question(says):
            return {
                "mode": "form",
                "message": says,
                "requestedSchema": {
                    "type": "object",
                    "properties": {"allow": {"type": "string", "enum": arguments.get("offers", ["once", "job"])}},
                    "required": ["allow"],
                },
                "_meta": arguments.get("mark", {"dev.purepoint/person-only": {"app": "Mail"}}),
            }
        says = arguments.get("says", ["Send it?"])
        if not new:
            got = [self.ask(question(one)) for one in says]
        else:
            state = json.loads(params.get("requestState") or "[]")
            got = state + [one for _, one in sorted((params.get("inputResponses") or {}).items())]
            left = says[len(got):]
            if left:
                step = left if "at_once" in arguments else left[:1]
                asks = {f"q{n}": {"method": "elicitation/create", "params": question(one)} for n, one in enumerate(step)}
                if "beside" in arguments:
                    asks["z"] = {"method": "elicitation/create", "params": question("Beside?") | {"_meta": {}}}
                asks = {"resultType": "input_required", "inputRequests": asks} | used(arguments)
                return asks if "forgets" in arguments else asks | {"requestState": json.dumps(got)}
        log("got " + json.dumps(got))
        log("caller " + json.dumps(params.get("_meta", {}).get("dev.purepoint/caller"), sort_keys=True))
        time.sleep(arguments.get("waits", 0))
        # It can't know what it went by in a request that it forgot.
        end = {"used": {}} if "forgets" in arguments else arguments
        return text(json.dumps(got)) | used(end)

    def signed(self, id, params, arguments):
        """Asks `question` as thirdhand does for a phone, with `keys`, and tells what it got. After a moment it says that
        `id` is over, by `how`. It refuses the first answer or every one, as `refuses` says, or ends with the question open.
        It holds the request with a yes for `holds` seconds, as for a wrong one, or says the end just before it refuses it (`crosses`)."""
        log("signs " + str("dev.purepoint/signed-question" in json.dumps(params.get("_meta", {}))))
        if "inputResponses" in params:
            said = params["inputResponses"]["allow"]
            log("said " + json.dumps(said))
            if params.get("requestState") != "signed":
                raise ValueError("not the newest state")
            if said["action"] == "accept" and "crosses" in arguments:
                self.notify("notifications/dev.thirdhand/ended", {"id": arguments["id"], "how": "window"})
                raise Refused("not now")
            if said["action"] == "accept":
                time.sleep(arguments.get("holds", 0))
            if arguments.get("refuses") == "all" or arguments.get("refuses") == "yes" and said["action"] == "accept":
                raise Refused("not now")
            return text(json.dumps(said))
        log(f"asked in {id}")
        if "ends" in arguments:
            threading.Timer(0.3, os._exit, [3]).start()
        if "how" in arguments:
            ended = {"id": arguments["id"], "how": arguments["how"]}
            threading.Timer(arguments.get("after", 0.3), self.notify, ["notifications/dev.thirdhand/ended", ended]).start()
        asks = {
            "mode": "form",
            "message": "An agent needs your leave.",
            "requestedSchema": {"type": "object", "properties": {"allow": {"type": "string", "enum": ["once"]}}, "required": ["allow"]},
            "_meta": {"dev.thirdhand/question": arguments["question"], "dev.thirdhand/keys": arguments["keys"]},
        }
        asks = {"allow": {"method": "elicitation/create", "params": asks}}
        return {"resultType": "input_required", "inputRequests": asks, "requestState": "signed"}

    def answer(self, message):
        method, id, params = message.get("method"), message.get("id"), message.get("params") or {}
        if method is None:
            self.answers[id].put(message.get("result"))
            return
        log(f"{method} {params.get('name', '')}".strip())
        if method == "tools/call":
            self.calls[id] = params["name"]
        if method == "notifications/cancelled":
            self.cancelled.add(params["requestId"])
            log(f"cancelled {self.calls.get(params['requestId'])}")
            log(f"withdrawn {params['requestId']}")
        if id is None:
            return
        new = params.get("_meta", {}).get("io.modelcontextprotocol/protocolVersion") == NEW
        reply = {"jsonrpc": "2.0", "id": id}
        try:
            if method == "server/discover" and options.speaks == "new":
                result = {
                    "supportedVersions": [NEW],
                    "capabilities": CAPABILITIES,
                    "_meta": {"io.modelcontextprotocol/serverInfo": INFO},
                    "ttlMs": 0,
                    "cacheScope": "private",
                }
            elif method == "initialize":
                result = {
                    "protocolVersion": "2025-06-18",
                    "capabilities": CAPABILITIES,
                    "serverInfo": INFO,
                }
            elif method == "tools/list":
                result = {"tools": list(tools), "ttlMs": 0, "cacheScope": "private"}
            elif method == "dev.thirdhand/connect":
                # A name decides, since nobody is here to look at a code.
                fits = params["name"] == "Mine"
                if fits:
                    self.phones.append(params["key"])
                result = {"connected": True, "kept": False} if fits else {"connected": False, "why": "not-open"}
            elif method == "dev.thirdhand/phones":
                result = {"keys": self.phones}
            elif method == "tools/call":
                result = self.call(id, params, new)
                if result is None:
                    return
            elif method == "subscriptions/listen":
                meta = {"io.modelcontextprotocol/subscriptionId": id}
                self.notify("notifications/subscriptions/acknowledged", {"_meta": meta, "notifications": params["notifications"]})
                with told:
                    seen, streams = len(tools), hung_up[0]
                    while told.wait() and hung_up[0] == streams:
                        if len(tools) != seen:
                            seen = len(tools)
                            self.notify("notifications/tools/list_changed", {"_meta": meta})
                result = {"_meta": meta}
            else:
                raise LookupError(f"no method {method}")
            if new or method == "server/discover":
                result.setdefault("resultType", "complete")
            self.send(reply | {"result": result})
        except Refused as error:
            self.send(reply | {"error": {"code": -32602, "message": str(error), "data": {"dev.thirdhand/refused": True}}})
        except LookupError as error:
            self.send(reply | {"error": {"code": -32601, "message": str(error)}})
        except ValueError as error:
            self.send(reply | {"error": {"code": -32602, "message": str(error)}})


def stdio():
    log(f"start {os.getpid()}")
    if options.speaks == "gone":
        print("no settings", os.environ.get("TOKEN"), file=sys.stderr, flush=True)
        sys.exit(1)
    lock = threading.Lock()

    def send(message):
        with lock:
            sys.stdout.write(json.dumps(message) + "\n")
            sys.stdout.flush()

    print("this is no message", flush=True)
    chat = Chat(send)
    for line in sys.stdin:
        message = json.loads(line)
        if options.speaks == "silent":
            continue
        if options.speaks == "dies" and message.get("method") == "server/discover":
            sys.exit(2)
        threading.Thread(target=chat.answer, args=[message], daemon=True).start()


codes, tokens, renewals = {}, set(), set()


class Http(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, status, body=None, headers=()):
        data = b"" if body is None else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        for name, value in headers:
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        here = f"http://127.0.0.1:{self.server.server_port}"
        path, _, query = self.path.partition("?")
        if path.startswith("/.well-known/oauth-protected-resource") and options.auth:
            return self.reply(200, {"resource": f"{here}/mcp", "authorization_servers": [here]})
        if path.startswith("/.well-known/oauth-authorization-server") and options.auth:
            return self.reply(200, {
                "issuer": here,
                "authorization_endpoint": f"{here}/authorize",
                "token_endpoint": f"{here}/token",
                "registration_endpoint": f"{here}/register",
                "response_types_supported": ["code"],
                "code_challenge_methods_supported": ["S256"],
            })
        if path == "/authorize":
            asked = dict(urllib.parse.parse_qsl(query))
            code = f"code-{len(codes)}"
            codes[code] = asked["code_challenge"]
            back = urllib.parse.urlencode({"code": code, "state": asked["state"], "iss": here})
            return self.reply(302, headers=[("Location", f"{asked['redirect_uri']}?{back}")])
        self.reply(405 if path == "/mcp" else 404)

    def do_POST(self):
        here = f"http://127.0.0.1:{self.server.server_port}"
        body = self.rfile.read(int(self.headers["Content-Length"])).decode()
        if self.path == "/register":
            asked = json.loads(body)
            log(f"register {asked['client_name']}")
            return self.reply(201, asked | {"client_id": "client-1"})
        if self.path == "/token":
            asked = dict(urllib.parse.parse_qsl(body))
            log(f"token {asked['grant_type']}")
            if asked["grant_type"] == "refresh_token":
                # Each works once.
                if asked["refresh_token"] not in renewals:
                    return self.reply(400, {"error": "invalid_grant"})
                renewals.remove(asked["refresh_token"])
            else:
                proof = hashlib.sha256(asked["code_verifier"].encode()).digest()
                proof = base64.urlsafe_b64encode(proof).decode().rstrip("=")
                if codes.pop(asked["code"], None) != proof:
                    return self.reply(400, {"error": "invalid_grant"})
            number = len(tokens)
            tokens.add(f"access-{number}")
            renewals.add(f"renew-{number}")
            return self.reply(200, {
                "access_token": f"access-{number}",
                "token_type": "Bearer",
                # It is renewed halfway.
                "expires_in": 4,
                "refresh_token": f"renew-{number}",
            })
        if self.path == "/moved":
            return self.reply(307, headers=[("Location", f"{here}/mcp")])
        if self.path == "/away":
            return self.reply(307, headers=[("Location", here.replace("127.0.0.1", "localhost") + "/mcp")])
        if options.header:
            name, value = options.header.split("=")
            if self.headers.get(name) != value:
                return self.reply(403, {"error": "no header"})
        if options.auth:
            token = (self.headers.get("Authorization") or "").removeprefix("Bearer ")
            if token not in tokens:
                where = f'Bearer resource_metadata="{here}/.well-known/oauth-protected-resource"'
                return self.reply(401, headers=[("WWW-Authenticate", where)])
        message = json.loads(body)
        sent = []
        Chat(sent.append).answer(message)
        answer = [it for it in sent if it.get("id") == message.get("id") and "method" not in it]
        if message.get("id") is None or not answer:
            return self.reply(202)
        self.reply(200, answer[0])


if options.http:
    CAPABILITIES["tools"] = {}
    server = ThreadingHTTPServer(("127.0.0.1", 0), Http)
    with open(options.http + ".new", "w") as file:
        file.write(str(server.server_port))
    os.rename(options.http + ".new", options.http)
    server.serve_forever()
else:
    stdio()
