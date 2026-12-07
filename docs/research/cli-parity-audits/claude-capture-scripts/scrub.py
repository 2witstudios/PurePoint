"""Scrub one fixture line: paths, account details and signatures.

Paths: these scripts become /tmp/scrubbed/scripts and their Python python3;
the run's temp root (SCRUB_ROOT) becomes /work for the project repos
and /tmp/scrubbed otherwise, its temp HOME /home/user; this machine's HOME
/home/user and the account name user; macOS temp folders /tmp/scrubbed. Accounts: emails become
user@example.com, organisation names Example Org, account and organisation
IDs zeros; thinking signatures REDACTED. Remote Control: the connect link
and environment REDACTED (they let a browser attach to the session), and
session and bridge IDs in links replaced.
"""
import json
import os
import re

ZERO = "00000000-0000-0000-0000-000000000000"
ID_KEYS = {"accountUuid", "organizationUuid", "orgId", "userId", "account_uuid",
           "organization_uuid", "userID", "deviceId"}
ORG_KEYS = {"organization", "organizationName", "orgName", "organization_name"}
SECRET_KEYS = {"connect_url", "environment_id", "work_secret"}
# Any other account, organisation or user ID, such as `stored_login_organization_uuid`.
ID_KEY = re.compile(r"(org|organization|account|user)_?(uuid|id)$", re.IGNORECASE)


def scrub_text(s):
    root = os.environ.get("SCRUB_ROOT", "/nonexistent")
    for prefix in ("/private" + root, root):
        s = re.sub(re.escape(prefix) + r"/[epm]/work", "/work", s)
        # Claude's per-project folder names the path with dashes.
        dashed = prefix.replace("/", "-")
        s = re.sub(re.escape(dashed) + r"-[epm]-work", "-work", s)
        s = s.replace(prefix + "/home", "/home/user")
        s = s.replace(prefix, "/tmp/scrubbed")
    s = re.sub(r"(/private)?/var/folders/[^\"\\ ]*", "/tmp/scrubbed", s)
    s = re.sub(r"(/private)?/tmp/claude-\d+[^\"\\ ]*", "/tmp/scrubbed", s)
    # The capture scripts (hook, MCP server) and the Python that runs them.
    s = s.replace(os.path.dirname(os.path.abspath(__file__)), "/tmp/scrubbed/scripts")
    s = re.sub(r"/home/user/[^\"\\ ]*/claude-capture-scripts", "/tmp/scrubbed/scripts", s)
    s = re.sub(r"/[^\"\\ ]*/bin/python3(\.\d+)?", "python3", s)
    s = s.replace(os.path.expanduser("~"), "/home/user")
    # The account name in listings (`ls -l` owner).
    login = os.path.basename(os.path.expanduser("~"))
    s = re.sub(r"(?<![\w/.-])" + re.escape(login) + r"(?![\w/.-])", "user", s)
    s = re.sub(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.(com|net|org|io|dev)\b", "user@example.com", s)
    # Synced plugins live under <organisation>_<account> IDs.
    s = re.sub(r"plugins/synced/[0-9a-f-]{36}_[0-9a-f-]{36}", f"plugins/synced/{ZERO}_{ZERO}", s)
    s = re.sub(r"\bsession_[A-Za-z0-9]{8,}", "session_01Scrubbed", s)
    s = re.sub(r"\bcse_[A-Za-z0-9]{8,}", "cse_01Scrubbed", s)
    s = re.sub(r"environment=[A-Za-z0-9_-]+", "environment=REDACTED", s)
    return s


def scrub_value(v, key=None):
    if isinstance(v, dict):
        out = {}
        for k, x in v.items():
            if (k in ID_KEYS or ID_KEY.search(k)) and isinstance(x, str):
                out[k] = ZERO
            elif k in SECRET_KEYS and isinstance(x, str):
                out[k] = "REDACTED"
            elif k in ID_KEYS and isinstance(x, str):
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


def scrub_stream(lines):
    """Scrub tool input that streams in pieces (`input_json_delta`): a path can be
    split across deltas, out of reach of a line-by-line scrub. Each block's pieces
    are scrubbed joined; the first delta carries the result and the rest are
    emptied, which the driver joins to the same input."""
    blocks = {}
    for line in lines:
        frame = line.get("frame") or {}
        event = frame.get("event") or {}
        delta = event.get("delta") or {}
        if frame.get("type") == "stream_event" and delta.get("type") == "input_json_delta":
            key = (frame.get("session_id"), frame.get("parent_tool_use_id"),
                   frame.get("api_message_id"), event.get("index"))
            blocks.setdefault(key, []).append(delta)
    for deltas in blocks.values():
        joined = "".join(d.get("partial_json", "") for d in deltas)
        clean = scrub_text(joined)
        if clean != joined:
            deltas[0]["partial_json"] = clean
            for d in deltas[1:]:
                d["partial_json"] = ""
    return lines

