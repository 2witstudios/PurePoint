"""Scrub one fixture line: paths, account details and signatures.

Paths: these scripts become /tmp/scrubbed/scripts and their Python python3;
the run's temp root (SCRUB_ROOT) becomes /work for the project repos
and /tmp/scrubbed otherwise, its temp HOME /home/user; this machine's HOME
/home/user; macOS temp folders /tmp/scrubbed. Accounts: emails become
user@example.com, organisation names Example Org, account and organisation
IDs zeros; thinking signatures REDACTED.
"""
import json
import os
import re

ZERO = "00000000-0000-0000-0000-000000000000"
ID_KEYS = {"accountUuid", "organizationUuid", "orgId", "userId", "account_uuid",
           "organization_uuid", "userID", "deviceId"}
ORG_KEYS = {"organization", "organizationName", "orgName", "organization_name"}


def scrub_text(s):
    root = os.environ.get("SCRUB_ROOT", "/nonexistent")
    for prefix in ("/private" + root, root):
        s = re.sub(re.escape(prefix) + r"/[ep]/work", "/work", s)
        # Claude's per-project folder names the path with dashes.
        dashed = prefix.replace("/", "-")
        s = re.sub(re.escape(dashed) + r"-[ep]-work", "-work", s)
        s = s.replace(prefix + "/home", "/home/user")
        s = s.replace(prefix, "/tmp/scrubbed")
    s = re.sub(r"(/private)?/var/folders/[^\"\\ ]*", "/tmp/scrubbed", s)
    s = re.sub(r"(/private)?/tmp/claude-\d+[^\"\\ ]*", "/tmp/scrubbed", s)
    # The capture scripts (hook, MCP server) and the Python that runs them.
    s = s.replace(os.path.dirname(os.path.abspath(__file__)), "/tmp/scrubbed/scripts")
    s = re.sub(r"/home/user/[^\"\\ ]*/claude-capture-scripts", "/tmp/scrubbed/scripts", s)
    s = re.sub(r"/[^\"\\ ]*/bin/python3(\.\d+)?", "python3", s)
    s = s.replace(os.path.expanduser("~"), "/home/user")
    s = re.sub(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.(com|net|org|io|dev)\b", "user@example.com", s)
    return s


def scrub_value(v, key=None):
    if isinstance(v, dict):
        out = {}
        for k, x in v.items():
            if k in ID_KEYS and isinstance(x, str):
                out[k] = ZERO
            elif k in ORG_KEYS and isinstance(x, str):
                out[k] = "Example Org"
            elif k == "signature" and isinstance(x, str):
                out[k] = "REDACTED"
            elif k == "email" and isinstance(x, str):
                out[k] = "user@example.com"
            else:
                out[k] = scrub_value(x, k)
        return out
    if isinstance(v, list):
        return [scrub_value(x) for x in v]
    if isinstance(v, str):
        return scrub_text(v)
    return v


def scrub_line(line):
    return json.dumps(scrub_value(json.loads(line)), ensure_ascii=False)
