import sys, json, os; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from cap import *; from mock import *
def fn_ns(call_id, ns, name, args):
    return {"type":"response.output_item.done","item":{"type":"function_call","call_id":call_id,"namespace":ns,"name":name,"arguments":json.dumps(args)}}
m=Mock()
repo=mkrepo('/tmp/cxwork/web')
h=home(m, extra='web_search = "live"', provider_extra='supports_standalone_web_search = true')
env=os.environ.copy(); env['CODEX_HOME']=h
s=Session(repo,'/tmp/cxcap/raw/m-web.ndjson',env=env)
s.init()
tid=s.req("thread/start",{"cwd":repo})['result']['thread']['id']
m.search.append({"output":"Result: Codex app-server docs at https://example.com/docs","results":[
  {"type":"text_result","ref_id":"turn0search0","url":"https://example.com/docs","title":"Codex app-server docs","snippet":"JSON-RPC protocol reference"},
  {"type":"text_result","ref_id":"turn0search1","url":"https://example.org/guide","title":"Guide"}]})
m.script.append(turn(fn_ns('ws-call','web','run',{"search_query":[{"q":"codex app-server docs"}]}),rid='w1'))
m.script.append(turn(message('m1','The docs are at https://example.com/docs.'),rid='w2'))
s.call("send: search the web for codex app-server docs (standalone web.run)")
r,d=s.turn({"threadId":tid,"input":[{"type":"text","text":"search the web","text_elements":[]}]})
print(d['params']['turn']['status'])
# hosted web_search_call with open_page / find_in_page action names
m.script.append(turn(web_search('ws2','',action={"type":"open_page","url":"https://example.com/docs"}),
                     web_search('ws3','',action={"type":"find_in_page","url":"https://example.com/docs","pattern":"JSON-RPC"}),
                     web_search('ws4','',action={"type":"search","query":"codex","queries":["codex","codex app-server"]}),message('m3','ok'),rid='w3'))
s.call("send: hosted web_search_call items (open_page, find_in_page, search with queries)")
s.turn({"threadId":tid,"input":[{"type":"text","text":"open the page","text_elements":[]}]})
print([ (q['path']) for q in m.requests if q['method']=='POST'])
print('tools:',[t.get('name') or t.get('type') for t in [q for q in m.requests if q['method']=='POST'][0]['body'].get('tools',[])][:30])
s.drain(1); s.close()
