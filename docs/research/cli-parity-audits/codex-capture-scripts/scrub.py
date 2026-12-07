"""Scrub raw captures into fixtures: python3 scrub.py out.ndjson raw1 [raw2 ...]

Several raw files are joined with a {"call":"restart"} line between them
(a new app-server process).
"""
import json, os, re, sys, base64

HOME = os.path.expanduser('~')
USER = os.path.basename(HOME)
# Extra words that must not survive scrubbing (e.g. the account email's local part).
EXTRA_LEAKS = [w for w in os.environ.get('SCRUB_LEAKS', '').split(',') if w]

TINY_PNG = open('/tmp/cxtools/red.b64').read().strip()


def scrub_text(s):
    s = re.sub(r'/private/var/folders/[^"\\ ]*?/T/cxhome-[a-z0-9_]+', '/home/user/.codex', s)
    s = re.sub(r'/var/folders/[^"\\ ]*?/T/cxhome-[a-z0-9_]+', '/home/user/.codex', s)
    s = re.sub(r'(/private)?/tmp/cxwork/[a-z0-9_-]+', '/work', s)
    s = s.replace(HOME + '/.codex', '/home/user/.codex')
    s = re.sub(re.escape(HOME) + r'/[^"\\]*?/\.pu/worktrees/wt-[a-z0-9]+', '/work', s)
    s = s.replace(HOME, '/home/user')
    s = re.sub(r'/home/user/\.pu/attachments/[^"\\]*', '/work/attachments/screenshot.png', s)
    s = re.sub(r'http://127\.0\.0\.1:\d+', 'http://mock.local', s)
    s = re.sub(r'[A-Za-z0-9._%+-]+@(gmail|icloud|outlook|yahoo)\.com', 'user@example.com', s)
    s = re.sub(r'user-[A-Za-z0-9]{20,}', 'user-REDACTED', s)
    return s


def scrub_value(v, key=None):
    if isinstance(v, dict):
        out = {}
        for k, x in v.items():
            if k in ('accountId', 'chatgptAccountId', 'installationId') and isinstance(x, str):
                out[k] = '00000000-0000-0000-0000-000000000000'
            elif k == 'serverName' and isinstance(x, str) and v.get('status') is not None:
                out[k] = 'host.local'
            elif k == 'email' and isinstance(x, str):
                out[k] = 'user@example.com'
            elif k == 'result' and isinstance(x, str) and x.startswith('iVBOR') and len(x) > 200:
                out[k] = TINY_PNG
            elif k == 'revisedPrompt' and isinstance(x, str) and len(x) > 120:
                out[k] = 'A small red square on a white background.'
            elif k == 'sha256' and isinstance(x, str):
                out[k] = '0' * 64
            else:
                out[k] = scrub_value(x, k)
        return out
    if isinstance(v, list):
        return [scrub_value(x) for x in v]
    if isinstance(v, str):
        return scrub_text(v)
    return v


def convert(lines):
    out = []
    pending_call = None
    for raw in lines:
        o = json.loads(raw)
        if 'call' in o:
            pending_call = o['call']
            continue
        if pending_call is not None and o.get('dir') == 'out':
            f = o['frame']
            note = scrub_text(pending_call)
            m = f.get('method')
            if m == 'turn/start':
                text = ''.join(i.get('text', '') for i in f['params'].get('input', []) if i.get('type') == 'text')
                out.append({'call': 'send', 'text': scrub_text(text), 'note': note})
            elif m == 'thread/compact/start':
                out.append({'call': 'compact', 'note': note})
            elif m == 'review/start':
                out.append({'call': 'review', 'note': note})
            else:
                out.append({'call': m or 'other', 'note': note})
            pending_call = None
        out.append(scrub_value(o))
    return out


def main():
    dest = sys.argv[1]
    rows = []
    for i, path in enumerate(sys.argv[2:]):
        if i:
            rows.append({'call': 'restart', 'note': 'a new codex app-server process'})
        rows += convert(open(path).read().splitlines())
    with open(dest, 'w') as f:
        for r in rows:
            f.write(json.dumps(r, separators=(',', ':'), ensure_ascii=False) + '\n')
    text = open(dest).read()
    for leak in ['/Users/', '/private/', 'claude-501', '@gmail', 'cxwork', 'cxhome', '127.0.0.1', USER] + EXTRA_LEAKS:
        if leak in text:
            print('LEAK', leak, dest)
    print(dest, len(rows), 'lines', len(text), 'bytes')


main()
