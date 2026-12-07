import sys, json, os; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from cap import *; from mock import *
m=Mock()
repo=mkrepo('/tmp/cxwork/implement')
h=home(m)
env=os.environ.copy(); env['CODEX_HOME']=h
s=Session(repo,'/tmp/cxcap/raw/m-implement.ndjson',env=env)
s.init()
tid=s.req("thread/start",{"cwd":repo})['result']['thread']['id']
mode=lambda k: {"mode":k,"settings":{"model":"gpt-6.2-sol","reasoning_effort":"low","developer_instructions":None}}
plan_text="<proposed_plan>\n# Fix add and test it\n\n1. Keep add() returning a + b\n2. Add tests/test_app.py\n</proposed_plan>"
m.script.append(turn(message('pm',plan_text),rid='p1'))
s.call("set mode plan; send: plan a test for add()")
s.turn({"threadId":tid,"input":[{"type":"text","text":"Plan a test for add()","text_elements":[]}],"collaborationMode":mode("plan")})
patch="*** Begin Patch\n*** Update File: src/app.py\n@@\n def add(a, b):\n-    return a + b\n+    \"\"\"Return the sum of a and b.\"\"\"\n+    return a + b\n*** Add File: tests/test_app.py\n+from src.app import add\n+\n+\n+def test_add():\n+    assert add(2, 3) == 5\n*** End Patch"
m.script.append(turn(fn_call('ap1','exec_command',{"cmd":"apply_patch <<'EOF'\n"+patch+"\nEOF\n"}),rid='i1'))
m.script.append(turn(message('im','Implemented the plan.'),rid='i2'))
s.call("implement plan: collaborationMode default + 'Implement the plan.' (what the TUI's 'Yes, implement this plan' sends)")
s.turn({"threadId":tid,"input":[{"type":"text","text":"Implement the plan.","text_elements":[]}],"collaborationMode":mode("default")})
reqs=[q for q in m.requests if q['method']=='POST']
dev=[x for x in reqs[1]['body']['input'] if x.get('role')=='developer']
print('implement turn developer msgs mention plan mode?', [json.dumps(d)[:200] for d in dev][-2:])
s.drain(1); s.close()
