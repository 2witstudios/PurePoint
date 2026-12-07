import sys, json, os; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from cap import *; from mock import *
m=Mock()
repo=mkrepo('/tmp/cxwork/summary')
h=home(m)
env=os.environ.copy(); env['CODEX_HOME']=h
s=Session(repo,'/tmp/cxcap/raw/m-summary.ndjson',env=env)
s.init()
ml=s.req("model/list",{})
print('models:',[x['id'] for x in ml['result']['data']][:3])
t=s.req("thread/start",{"cwd":repo})['result']
print('thread model',t.get('model'),t.get('reasoningEffort'), 'sandbox', t.get('sandbox'))
tid=t['thread']['id']
for summ in ['detailed','none']:
    m.script.append(turn(reasoning_added('rs1'), summary_part_added(0), summary_delta('**Checking the file**\n\nI read app.py.'), summary_part_added(1), summary_delta('Then I answer.',1),
        reasoning('rs1',['**Checking the file**\n\nI read app.py.','Then I answer.']), message_added('m1'), text_delta('Hi'), message('m1','Hi')))
    s.call(f"send with summary={summ}")
    r,d=s.turn({"threadId":tid,"input":[{"type":"text","text":"Say hi","text_elements":[]}],"effort":"low","summary":summ})
    print(summ, d['params']['turn']['status'], d['params']['turn'].get('error'))
for q in m.requests:
    if q['method']=='POST': print(q['path'], json.dumps(q['body'].get('reasoning')), q['body'].get('model'), q['body'].get('service_tier'), q['body'].get('include'))
    else: print(q)
s.drain(2); s.close()
