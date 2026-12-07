#!/usr/bin/env python3
"""Tiny stdio MCP server: tool `ask` elicits a form; tool `ask_url` an URL elicitation."""
import sys, json
log=open('/tmp/cxcap/raw/mcp-server.log','a')
def send(o):
    sys.stdout.write(json.dumps(o)+"\n"); sys.stdout.flush(); log.write('OUT '+json.dumps(o)+'\n'); log.flush()
pending={}
nid=1000
for line in sys.stdin:
    log.write('IN '+line); log.flush()
    msg=json.loads(line)
    meth=msg.get('method')
    if meth=='initialize':
        send({"jsonrpc":"2.0","id":msg['id'],"result":{"protocolVersion":msg['params'].get('protocolVersion','2025-06-18'),"capabilities":{"tools":{}},"serverInfo":{"name":"elicit","version":"0.1"}}})
    elif meth=='tools/list':
        send({"jsonrpc":"2.0","id":msg['id'],"result":{"tools":[
          {"name":"ask","description":"Ask the user for a deploy target","inputSchema":{"type":"object","properties":{}}}]}})
    elif meth=='tools/call':
        nid+=1; pending[nid]=msg['id']
        send({"jsonrpc":"2.0","id":nid,"method":"elicitation/create","params":{"message":"Where should I deploy?","requestedSchema":{"type":"object","properties":{
            "target":{"type":"string","title":"Target","enum":["staging","production"],"enumNames":["Staging","Production"]},
            "notes":{"type":"string","title":"Notes","description":"Anything else?"},
            "confirm":{"type":"boolean","title":"Confirm","default":False}},"required":["target"]}}})
    elif 'result' in msg and msg.get('id') in pending:
        cid=pending.pop(msg['id'])
        send({"jsonrpc":"2.0","id":cid,"result":{"content":[{"type":"text","text":"elicitation result: "+json.dumps(msg['result'])}]}})
    elif 'error' in msg and msg.get('id') in pending:
        cid=pending.pop(msg['id'])
        send({"jsonrpc":"2.0","id":cid,"result":{"isError":True,"content":[{"type":"text","text":"elicitation error: "+json.dumps(msg['error'])}]}})
    elif 'id' in msg and meth:
        send({"jsonrpc":"2.0","id":msg['id'],"result":{}})
