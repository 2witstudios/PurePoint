# The two review targets m5_review did not record: uncommittedChanges and custom,
# each run inline to turn/completed. MOCK PROVIDER: the model is scripted.
import sys, json, os, subprocess; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from cap import *; from mock import *
m=Mock()
repo=mkrepo('/tmp/cxwork/review2')
# An uncommitted change for the uncommittedChanges review to find.
open(repo+'/src/app.py','w').write("def add(a, b):\n    return a - b\n")
h=home(m)
env=os.environ.copy(); env['CODEX_HOME']=h
s=Session(repo,'/tmp/cxcap/raw/m-review-targets.ndjson',env=env)
s.init()
tid=s.req("thread/start",{"cwd":repo})['result']['thread']['id']
review_json=json.dumps({"findings":[{"title":"[P1] add() subtracts","body":"`add` returns `a - b`.","confidence_score":0.9,"priority":1,"code_location":{"absolute_file_path":repo+"/src/app.py","line_range":{"start":2,"end":2}}}],"overall_correctness":"patch is incorrect","overall_explanation":"add() is broken.","overall_confidence_score":0.9})
for target,label in [({"type":"uncommittedChanges"},"uncommittedChanges"),({"type":"custom","instructions":"Check the error handling"},"custom")]:
    m.script.append(turn(message('rv',review_json),rid='rv-'+label))
    s.call(f"review/start target {label}")
    r=s.req("review/start",{"threadId":tid,"target":target})
    print(label, json.dumps(r)[:300])
    s.pump(lambda f: f.get("method")=="turn/completed", 120)
    s.drain(1)
reqs=[q for q in m.requests if q['method']=='POST']
for q in reqs:
    print('REQ last input:', json.dumps(q['body'].get('input',[])[-1])[:400])
json.dump(reqs, open('/tmp/cxcap/raw/m-review-targets.requests.json','w'))
s.close()
