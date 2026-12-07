#!/usr/bin/env python3
"""Inline base.css/base.js and the logo into each cpNN.src.html -> cpNN.html (the exact canvas body)."""
import pathlib,base64,sys
d=pathlib.Path(__file__).parent
css=(d/'base.css').read_text(); js=(d/'base.js').read_text()
logo='data:image/png;base64,'+base64.b64encode((d/'logo64.png').read_bytes()).decode()
only=sys.argv[1:]
for src in sorted(d.glob('cp*.src.html')):
    if only and not any(src.name.startswith(o) for o in only): continue
    out=src.read_text().replace('/*@BASE_CSS*/',css).replace('/*@BASE_JS*/',js).replace('@LOGO@',logo)
    (d/src.name.replace('.src','')).write_text(out); print('built',src.name.replace('.src',''),len(out.splitlines()),'lines')
