import sys, json, os, time, subprocess; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from cap import *; from mock import *
m=Mock()
repo=mkrepo('/tmp/cxwork/review')
subprocess.run("git checkout -qb pu/feature && printf 'def add(a, b):\\n    return a - b\\n' > src/app.py && git -c user.name=t -c user.email=t@example.com commit -qam 'Change add'", shell=True, cwd=repo, check=True)
sha=subprocess.run("git rev-parse HEAD",shell=True,cwd=repo,capture_output=True,text=True).stdout.strip()
h=home(m)
env=os.environ.copy(); env['CODEX_HOME']=h
s=Session(repo,'/tmp/cxcap/raw/m-review.ndjson',env=env)
s.init()
tid=s.req("thread/start",{"cwd":repo})['result']['thread']['id']
review_json=json.dumps({"findings":[{"title":"[P1] add() subtracts","body":"`add` returns `a - b`, so every caller gets the wrong sum.","confidence_score":0.9,"priority":1,"code_location":{"absolute_file_path":repo+"/src/app.py","line_range":{"start":2,"end":2}}}],"overall_correctness":"patch is incorrect","overall_explanation":"add() is broken.","overall_confidence_score":0.9})
for target,label in [({"type":"baseBranch","branch":"main"},"baseBranch main"),({"type":"commit","sha":sha,"title":"Change add"},"commit")]:
    m.script.append(turn(message('rv',review_json),rid='rv-'+target['type']))
    s.call(f"review/start target {label}")
    r=s.req("review/start",{"threadId":tid,"target":target})
    print(json.dumps(r)[:300])
    s.pump(lambda f: f.get("method")=="turn/completed", 120)
    s.drain(1)
s.call("review/start delivery detached (commit)")
m.script.append(turn(message('rv',review_json),rid='rv-det'))
r=s.req("review/start",{"threadId":tid,"target":{"type":"uncommittedChanges"},"delivery":"detached"})
print('detached:',json.dumps(r)[:400])
s.drain(4)
reqs=[q for q in m.requests if q['method']=='POST']
for q in reqs:
    ins=q['body'].get('input',[])
    print('REQ last input:', json.dumps(ins[-1])[:600])
s.close()
