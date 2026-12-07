#!/usr/bin/env python3
"""Stdio MCP server `demo` for the live check: `ask` elicits a form, `open_page`
asks the person to open a page (URL-mode elicitation, finished with
`notifications/elicitation/complete`). Every message is appended to argv[1]."""
import json
import sys
import uuid

LOG = open(sys.argv[1], "a", buffering=1)
pending = {}
next_id = 1000


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()
    LOG.write(json.dumps({"dir": "server", "message": message}) + "\n")


TOOLS = [
    {"name": "ask", "description": "Ask the person where to deploy (a form).",
     "inputSchema": {"type": "object", "properties": {}}},
    {"name": "open_page", "description": "Ask the person to open the deploy dashboard page.",
     "inputSchema": {"type": "object", "properties": {}}},
]

for line in sys.stdin:
    message = json.loads(line)
    LOG.write(json.dumps({"dir": "client", "message": message}) + "\n")
    method = message.get("method")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": message["id"], "result": {
            "protocolVersion": message["params"].get("protocolVersion", "2025-06-18"),
            "capabilities": {"tools": {}}, "serverInfo": {"name": "demo", "version": "0.1"}}})
    elif method == "tools/list":
        send({"jsonrpc": "2.0", "id": message["id"], "result": {"tools": TOOLS}})
    elif method == "tools/call":
        next_id += 1
        tool = message["params"]["name"]
        pending[next_id] = (message["id"], tool, None)
        if tool == "ask":
            params = {"mode": "form", "message": "Where should I deploy?", "requestedSchema": {
                "type": "object", "properties": {
                    "target": {"type": "string", "title": "Target", "enum": ["staging", "production"]},
                    "notes": {"type": "string", "title": "Notes"}},
                "required": ["target"]}}
        else:
            elicitation = str(uuid.uuid4())
            pending[next_id] = (message["id"], tool, elicitation)
            params = {"mode": "url", "message": "Open the deploy dashboard to approve the release.",
                      "url": "https://example.com/deploy/approve", "elicitationId": elicitation}
        send({"jsonrpc": "2.0", "id": next_id, "method": "elicitation/create", "params": params})
    elif message.get("id") in pending and ("result" in message or "error" in message):
        call, tool, elicitation = pending.pop(message["id"])
        answer = message.get("result") or {"error": message.get("error")}
        if elicitation and answer.get("action") == "accept":
            send({"jsonrpc": "2.0", "method": "notifications/elicitation/complete",
                  "params": {"elicitationId": elicitation}})
        send({"jsonrpc": "2.0", "id": call, "result": {"content": [
            {"type": "text", "text": f"{tool} answered: {json.dumps(answer)}"}]}})
    elif "id" in message and method:
        send({"jsonrpc": "2.0", "id": message["id"], "result": {}})
