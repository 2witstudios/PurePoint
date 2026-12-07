import sys, json, os; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from cap import *; from mock import *
m=Mock(); repo=mkrepo('/tmp/cxwork/summary2')
h=home(m); env=os.environ.copy(); env['CODEX_HOME']=h
s=Session(repo,'/tmp/cxcap/raw/m-summary2.ndjson',env=env); s.init()
tid=s.req("thread/start",{"cwd":repo})['result']['thread']['id']
for summ in [None,'auto','concise',None]:
    m.script.append(turn(reasoning('rs','**Plan**\n\nShort.' if summ else '**Default**'), message('m','ok')))
    p={"threadId":tid,"input":[{"type":"text","text":"hi","text_elements":[]}]}
    if summ: p['summary']=summ
    s.call(f"send with summary={summ}")
    s.turn(p)
for q in [q for q in m.requests if q['method']=='POST']: print(json.dumps(q['body'].get('reasoning')))
s.close()
