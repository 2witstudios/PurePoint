"""What `config/read` reports for Plan's effort (`plan_mode_reasoning_effort`).

Two mock-provider homes, no model turn: one sets `plan_mode_reasoning_effort`
and one leaves it unset. Codex 0.173 rejects a config-file `profile = …`
("no longer supported; use `--profile`"), so the top-level key is the one. Records `/tmp/cxcap/raw/m-config.ndjson`.
"""
import sys, os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from cap import *; from mock import *
m = Mock()
repo = mkrepo('/tmp/cxwork/config')
log = '/tmp/cxcap/raw/m-config.ndjson'
SEEN = []
os.makedirs(os.path.dirname(log), exist_ok=True)
for label, extra in [("plan_mode_reasoning_effort = high", 'plan_mode_reasoning_effort = "high"'),
                     ("plan_mode_reasoning_effort unset", "")]:
    env = os.environ.copy(); env['CODEX_HOME'] = home(m, extra=extra)
    s = Session(repo, log + {0: '', 1: '.unset'}[len(SEEN)], env=env); SEEN.append(label)
    s.init()
    s.call(f"config/read with {label}")
    r = s.req("config/read", {"cwd": repo})
    c = r.get('result', {}).get('config', {})
    print('  profile:', c.get('profile'), '| profiles:', json.dumps(c.get('profiles')))
    print(label, '->', r.get('result', {}).get('config', {}).get('plan_mode_reasoning_effort', 'ABSENT'),
          '| model_reasoning_effort:', r.get('result', {}).get('config', {}).get('model_reasoning_effort'))
    s.close() if hasattr(s, 'close') else s.proc.terminate()
