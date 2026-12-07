import sys, json, os, time; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from cap import *; from mock import *
m=Mock()
repo=mkrepo('/tmp/cxwork/plan')
h=home(m)
env=os.environ.copy(); env['CODEX_HOME']=h
def answer(s,f):
    if f['method']=='item/tool/requestUserInput':
        qs=f['params']['questions']
        return {"answers":{q['id']:{"answers":[q['options'][0]['label'] if q.get('options') else 'custom answer']} for q in qs}}
s=Session(repo,'/tmp/cxcap/raw/m-plan.ndjson',env=env,answer=answer)
s.init()
tid=s.req("thread/start",{"cwd":repo})['result']['thread']['id']
plan_mode={"mode":"plan","settings":{"model":"gpt-6.2-sol","reasoning_effort":"low","developer_instructions":None}}
# plan turn 1: asks a question with request_user_input, then proposes a plan
m.script.append(turn(fn_call('q1','request_user_input',{"questions":[{"id":"lang","header":"Language","question":"Which language should the tests use?","options":[{"label":"pytest (Recommended)","description":"Use pytest"},{"label":"unittest","description":"Use the stdlib"}]}]}),rid='p1'))
plan_text="Here is the plan.\n\n<proposed_plan>\n# Add tests\n\n1. Create tests/test_app.py\n2. Cover add()\n</proposed_plan>"
m.script.append(turn(message_added('pm1'), text_delta("Here is the plan.\n\n<proposed_plan>\n# Add tests\n\n"), text_delta("1. Create tests/test_app.py\n2. Cover add()\n</proposed_plan>"), message('pm1',plan_text),rid='p2'))
s.call("send in plan mode: plan tests for add()")
r,d=s.turn({"threadId":tid,"input":[{"type":"text","text":"Plan tests for add()","text_elements":[]}],"collaborationMode":plan_mode})
print(d['params']['turn']['status'])
reqs=[q for q in m.requests if q['method']=='POST']
print('dev instr has plan?', any('plan' in json.dumps(x).lower() for x in reqs[0]['body'].get('input',[])[:3]))
print('tools in plan:', [t.get('name') or t.get('type') for t in reqs[0]['body'].get('tools',[])])
print('fn output delivered:', [x for x in reqs[1]['body']['input'] if x.get('type')=='function_call_output'])
s.drain(1); s.close()
json.dump(m.requests, open('/tmp/cxcap/raw/m-plan.requests.json','w'))
