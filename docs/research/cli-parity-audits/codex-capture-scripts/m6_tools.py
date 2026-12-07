import sys, json, os, time, subprocess; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from cap import *; from mock import *
m=Mock()
repo=mkrepo('/tmp/cxwork/tools')
h=home(m, extra='web_search = "live"', features={"image_generation": True})
env=os.environ.copy(); env['CODEX_HOME']=h
s=Session(repo,'/tmp/cxcap/raw/m-tools.ndjson',env=env)
s.init()
tid=s.req("thread/start",{"cwd":repo})['result']['thread']['id']
def go(label, events, params=None):
    m.script.append(events)
    s.call(label)
    p={"threadId":tid,"input":[{"type":"text","text":label,"text_elements":[]}]}
    p.update(params or {})
    r,d=s.turn(p)
    if d is None: print(label,'ERR',json.dumps(r)[:400]); return r
    print(label, d['params']['turn']['status'], d['params']['turn'].get('error'))
    return r
go("web search", turn(web_search_added('ws1'), web_search('ws1','codex app-server docs'),
    web_search('ws2',None,action={"type":"openPage","url":"https://example.com/docs"}),
    message('m1','Found the docs at https://example.com/docs.'), rid='w1'))
b64=open('/tmp/cxtools/red.b64').read()
go("generate an image", turn({"type":"response.output_item.added","item":{"type":"image_generation_call","id":"ig1","status":"in_progress"}},
    image_gen('ig1','A small red square on white', b64), message('m2','Here is the image.'), rid='i1'))
go("failed image", turn(image_gen('ig2','A cat', '', status='failed'), message('m3','The image failed.'), rid='i2'))
# service tiers
for tier in ['priority','fast','flex','default','bogus']:
    go(f"serviceTier {tier}", turn(message('mt','ok'),rid='t-'+tier), {"serviceTier":tier})
go("serviceTierForTurn priority", turn(message('mt','ok'),rid='tft'), {"serviceTierForTurn":"priority"})
# sandbox policies per turn
for pol in [{"type":"readOnly"},{"type":"workspaceWrite","networkAccess":True},{"type":"dangerFullAccess"}]:
    go(f"sandboxPolicy {pol['type']}", turn(fn_call('c-'+pol['type'],'exec_command',{"cmd":"touch sandbox-"+pol['type']+".txt"}),rid='s1-'+pol['type']), {"sandboxPolicy":pol,"approvalPolicy":"never"}) if False else None
    m.script.append(turn(fn_call('c-'+pol['type'],'exec_command',{"cmd":"touch sandbox-"+pol['type']+".txt"}),rid='s1-'+pol['type']))
    m.script.append(turn(message('ms','done'),rid='s2-'+pol['type']))
    s.call(f"send with sandboxPolicy {pol['type']}: touch a file")
    r,d=s.turn({"threadId":tid,"input":[{"type":"text","text":"touch","text_elements":[]}],"sandboxPolicy":pol,"approvalPolicy":"never"})
    print(pol['type'], 'file created:', os.path.exists(f"{repo}/sandbox-{pol['type']}.txt"))
s.drain(1)
for q in m.requests:
    if q['method']=='POST': print(q['body'].get('service_tier'), [t.get('type') for t in q['body'].get('tools',[]) if t.get('type')!='function'])
s.close()
for sb in ['read-only','workspace-write','danger-full-access','bogus']:
    s2=Session(repo,'/tmp/cxcap/raw/m-sandbox-%s.ndjson'%sb,env=env); s2.init()
    r=s2.req("thread/start",{"cwd":repo,"sandbox":sb,"ephemeral":True})
    print(sb, json.dumps(r.get('result',{}).get('sandbox') or r.get('error'))[:300]); s2.close()
