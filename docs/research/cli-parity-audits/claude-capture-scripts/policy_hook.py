#!/usr/bin/env python3
"""PreToolUse hook on Bash for the live check: blocks (exit 2) any command
holding the word `forbidden`, and passes the rest with a line on stdout."""
import json
import sys

command = json.load(sys.stdin).get("tool_input", {}).get("command", "")
if "forbidden" in command:
    print("Blocked by the project policy: commands with 'forbidden' are not allowed.",
          file=sys.stderr)
    sys.exit(2)
print("policy check passed")
