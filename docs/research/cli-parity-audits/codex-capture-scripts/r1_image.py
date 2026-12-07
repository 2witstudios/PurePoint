import sys, json, os; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from cap import *
s=Session('/tmp','/tmp/cxcap/raw/real-image.ndjson')
s.init()
tid="01a23dda-6b75-7ff2-81e0-0230af35c02f"; turn="01a23dff-306b-7b52-95cc-91c872e047a8"
r=s.req("thread/items/list",{"threadId":tid,"turnId":turn,"limit":200})
items=r.get('result',{}).get('data',[])
print('err',r.get('error')); print(len(items), sorted(set(i.get('type') for i in items)))
for i in items:
    if i.get('type') in ('imageGeneration','webSearch'):
        print(json.dumps({k:(v[:60] if isinstance(v,str) else v) for k,v in i.items()})[:700])
s.close()
