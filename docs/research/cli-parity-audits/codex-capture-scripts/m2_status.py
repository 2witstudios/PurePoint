import sys, json, os, time; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from cap import *; from mock import *
m=Mock()
repo=mkrepo('/tmp/cxwork/status')
# a project-level config with an unknown key -> configWarning? and a deprecated key -> deprecationNotice?
h=home(m, retries=2, extra='experimental_use_freeform_apply_patch = true\nexperimental_instructions_file = "x.md"')
env=os.environ.copy(); env['CODEX_HOME']=h
s=Session(repo,'/tmp/cxcap/raw/m-status.ndjson',env=env)
s.init()
tid=s.req("thread/start",{"cwd":repo})['result']['thread']['id']
now=int(time.time())
rl={"x-codex-primary-used-percent":"92.5","x-codex-primary-window-minutes":"300","x-codex-primary-reset-at":str(now+3600),
    "x-codex-secondary-used-percent":"41","x-codex-secondary-window-minutes":"10080","x-codex-secondary-reset-at":str(now+86400*3),
    "x-codex-credits-has-credits":"false","x-codex-credits-unlimited":"false"}
# 1: rate limit headers with both windows
m.script.append({"events":turn(message('m1','ok')),"headers":rl})
s.call("send: rate-limit headers with primary and secondary windows")
r,d=s.turn({"threadId":tid,"input":[{"type":"text","text":"hi","text_elements":[]}]})
# 2: two 500s then success -> willRetry errors
m.script += [{"status":500,"body":{"error":{"message":"server overloaded","type":"server_error"}}},
             {"status":503,"body":{"error":{"message":"Service Unavailable"}}},
             turn(message('m2','recovered'),rid='resp-2')]
s.call("send: HTTP 500 then 503 then success (retry)")
r,d=s.turn({"threadId":tid,"input":[{"type":"text","text":"retry","text_elements":[]}]})
print('retry turn', d['params']['turn']['status'])
# 3: stream cut mid-way then success -> stream error / reconnecting
m.script += [{"events":[created('resp-3'),message_added('m3'),text_delta('par')],"cut":True},
             turn(message('m3b','after reconnect'),rid='resp-3b')]
s.call("send: SSE stream dropped before response.completed, then success")
r,d=s.turn({"threadId":tid,"input":[{"type":"text","text":"stream","text_elements":[]}]})
print('stream turn', d['params']['turn']['status'])
# 4: 429 usage limit reached with reached-type header -> failure
m.script += [{"status":429,"headers":{**rl,"x-codex-primary-used-percent":"100","x-codex-rate-limit-reached-type":"rate_limit_reached"},
              "body":{"error":{"type":"usage_limit_reached","message":"You've hit your usage limit.","plan_type":"plus","resets_at":now+3600,"resets_in_seconds":3600}}}]
s.call("send: HTTP 429 usage_limit_reached")
r,d=s.turn({"threadId":tid,"input":[{"type":"text","text":"limit","text_elements":[]}]})
print('limit turn', d['params']['turn']['status'], d['params']['turn']['error'])
# 5: manual compaction
m.script.append(turn(message('c1','Summary: the user said hi.'),rid='resp-c'))
s.call("compact: thread/compact/start")
s.req("thread/compact/start",{"threadId":tid})
s.pump(lambda f: f.get("method")=="turn/completed", 120)
s.drain(2)
s.close()
print(json.dumps([q.get('body',{}).get('input',[])[-1:] for q in m.requests if q['method']=='POST'][-1])[:500])
