import sys, json, os; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from cap import *; from mock import *
m=Mock()
repo=mkrepo('/tmp/cxwork/elicit')
h=home(m, approval="on-request", extra='[mcp_servers.elicit]\ncommand = "python3"\nargs = ["'+os.path.join(os.path.dirname(os.path.abspath(__file__)),"mcp_elicit.py")+'"]\n')
env=os.environ.copy(); env['CODEX_HOME']=h
answers=[{"action":"accept","content":{"target":"staging","notes":"after lunch","confirm":True}},{"action":"decline","content":None},{"action":"cancel","content":None}]
approvals=[{"action":"accept","content":None}]
def answer(s,f):
    if f['method']=='mcpServer/elicitation/request':
        meta=f['params'].get('_meta') or {}
        if meta.get('codex_approval_kind')=='mcp_tool_call':
            return {"action":"accept","content":None,"_meta":{"persist":"session"}} if not approvals else approvals.pop(0)
        return answers.pop(0)
    if 'requestApproval' in f['method']:
        return {"decision":"accept"}
s=Session(repo,'/tmp/cxcap/raw/m-elicit.ndjson',env=env,answer=answer)
s.init()
tid=s.req("thread/start",{"cwd":repo})['result']['thread']['id']
s.drain(3)
print(json.dumps(s.req("mcpServerStatus/list",{}).get('result'))[:600])
def ns_call(cid):
    return {"type":"response.output_item.done","item":{"type":"function_call","call_id":cid,"namespace":"mcp__elicit","name":"ask","arguments":"{}"}}
for i,label in enumerate(["approval accepted once; form accepted with content","approval accepted for session; form declined", "approval remembered (no prompt); form cancelled"]):
    m.script.append(turn(ns_call(f'mc{i}'),rid=f'e{i}a'))
    m.script.append(turn(message(f'em{i}','done'),rid=f'e{i}b'))
    s.call(f"send: model calls MCP tool elicit/ask; elicitation {label}")
    r,d=s.turn({"threadId":tid,"input":[{"type":"text","text":"deploy","text_elements":[]}]})
    print(label, d['params']['turn']['status'])
reqs=[q for q in m.requests if q['method']=='POST']
print('tools:', [ (t.get('name'), t.get('type')) for t in reqs[0]['body'].get('tools',[])][:40])
for q in reqs:
    for x in q['body'].get('input',[]):
        if x.get('type')=='function_call_output': print('OUT', json.dumps(x)[:300])
s.drain(1); s.close()
