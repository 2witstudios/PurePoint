# Labelled MOCK-PROVIDER capture (CX-I): real codex 0.173 app-server, scripted
# Responses provider. Shows that app-server does not interpret TUI slash
# commands sent as turn text (they reach the model literally), and records
# the startup configWarning / deprecationNotice the driver now surfaces.
import sys, json, os, subprocess; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from cap import *; from mock import *
m=Mock()
repo=mkrepo('/tmp/cxwork/slash')
os.makedirs(repo+'/.codex',exist_ok=True)
open(repo+'/.codex/config.toml','w').write('model_reasoning_effort = "low"\n')
h=home(m, features={"collab": True})
env=os.environ.copy(); env['CODEX_HOME']=h
s=Session(repo,'/tmp/cxcap/raw/m-slash.ndjson',env=env)
s.init()
tid=s.req("thread/start",{"cwd":repo})['result']['thread']['id']
s.drain(2)
for i,text in enumerate(["/fast","/compact","/plan sketch it"]):
    m.script.append(turn(message(f'a{i}','ok'),rid=f'r{i}'))
    s.call(f"turn/start with literal text {text}")
    s.turn({"threadId":tid,"input":[{"type":"text","text":text}]})
    s.drain(1)
for q in [q for q in m.requests if q['method']=='POST']:
    ins=q['body'].get('input',[])
    print('MODEL SAW:', json.dumps(ins[-1])[:300], '| tier:', q['body'].get('service_tier'))
s.close()
