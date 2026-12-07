import sys, json; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from cap import *
repo=mkrepo('/tmp/cxwork/limit')
s=Session(repo,'/tmp/cxcap/raw/limit.ndjson')
s.init()
t=s.req("thread/start",{"cwd":repo})['result']['thread']['id']
s.req("account/rateLimits/read",None)
s.call("send: Say hi")
r,done=s.turn({"threadId":t,"input":[{"type":"text","text":"Say hi in one word.","text_elements":[]}],"effort":"low","summary":"auto"},timeout=120)
print(json.dumps(r)[:400]); print(json.dumps(done)[:1500])
s.drain(3)
s.close()
