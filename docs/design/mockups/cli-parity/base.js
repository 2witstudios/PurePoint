/* Shared canvas runtime: theme toggle, harness switcher, popovers/menus with keyboard, announcer, icons. */
const $=(s,r=document)=>r.querySelector(s), $$=(s,r=document)=>Array.from(r.querySelectorAll(s));
const esc=s=>String(s).replace(/[&<>"]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
const IC={
  chev:'<svg class="chev" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" aria-hidden="true"><path d="M6 9l6 6 6-6"/></svg>',
  right:'<svg class="chev" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" aria-hidden="true"><path d="M9 6l6 6-6 6"/></svg>',
  shield:'<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round" aria-hidden="true"><path d="M12 3l7 3v6c0 4.5-3 7.5-7 9-4-1.5-7-4.5-7-9V6z"/></svg>',
  plan:'<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M9 6h11M9 12h11M9 18h11M4 6h.01M4 12h.01M4 18h.01"/></svg>',
  gauge:'<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M4 18a8 8 0 1 1 16 0"/><path d="M12 18l4-6"/></svg>',
  gear:'<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 7h10M18 7h2M4 17h4M12 17h8"/><circle cx="16" cy="7" r="2"/><circle cx="10" cy="17" r="2"/></svg>',
  plus:'<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M12 5v14M5 12h14"/></svg>',
  up:'<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 19V5M5 12l7-7 7 7"/></svg>',
  stop:'<svg width="12" height="12" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><rect x="5" y="5" width="14" height="14" rx="2"/></svg>',
  dots:'<svg width="18" height="18" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><circle cx="5" cy="12" r="1.6"/><circle cx="12" cy="12" r="1.6"/><circle cx="19" cy="12" r="1.6"/></svg>',
  check:'<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5 12l5 5 9-10"/></svg>',
  rewind:'<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 12a8 8 0 1 0 2.4-5.7"/><path d="M4 4v4h4"/></svg>',
  term:'<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 6l5 6-5 6M12 18h8"/></svg>',
  clock:'<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/></svg>',
  alert:'<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M12 8v5M12 16.5v.01"/></svg>',
  globe:'<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c3 3.5 3 14.5 0 18M12 3c-3 3.5-3 14.5 0 18"/></svg>',
  link:'<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1"/><path d="M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"/></svg>',
  ext:'<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M14 4h6v6M20 4l-9 9M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5"/></svg>',
  search:'<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="11" cy="11" r="7"/><path d="M20 20l-3.5-3.5"/></svg>',
  sun:'<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M2 12h2M20 12h2M5 5l1.4 1.4M17.6 17.6L19 19M5 19l1.4-1.4M17.6 6.4L19 5"/></svg>',
  x:'<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18"/></svg>'
};
const ring=(pct,size=16,stroke=5,col='var(--t2)')=>{const c=2*Math.PI*14,d=Math.max(0,Math.min(1,pct/100))*c;return `<svg width="${size}" height="${size}" viewBox="0 0 36 36" aria-hidden="true"><circle cx="18" cy="18" r="14" fill="none" stroke="var(--borderbtn)" stroke-width="${stroke}"/><circle cx="18" cy="18" r="14" fill="none" stroke="${col}" stroke-width="${stroke}" stroke-dasharray="${d.toFixed(1)} 200" stroke-linecap="round" transform="rotate(-90 18 18)"/></svg>`};

/* Theme: the PageSpace bridge sets .dark; the board toggle flips it locally. */
function wireTheme(){const b=$('#themeBtn');if(!b)return;const lab=()=>{const d=document.documentElement.classList.contains('dark');b.textContent=d?'Dark':'Light';b.setAttribute('aria-label','Appearance: '+(d?'Dark':'Light')+'. Switch')};b.onclick=()=>{document.documentElement.classList.toggle('dark');lab()};new MutationObserver(lab).observe(document.documentElement,{attributes:true,attributeFilter:['class']});lab()}

/* Harness switcher: [data-harness] buttons in #harness; [data-only="claude codex"] blocks shown per harness. */
let H='claude';const harnessHooks=[];
function onHarness(f){harnessHooks.push(f)}
function setHarness(h){H=h;document.body.dataset.h=h;$$('#harness [data-harness]').forEach(b=>b.setAttribute('aria-pressed',b.dataset.harness===h));$$('[data-only]').forEach(el=>{el.hidden=!el.dataset.only.split(' ').includes(h)});closePops();harnessHooks.forEach(f=>f(h))}
function wireHarness(def){$$('#harness [data-harness]').forEach(b=>b.onclick=()=>setHarness(b.dataset.harness));setHarness(def||'claude')}
const AGENT={claude:'Claude',codex:'Codex',opencode:'OpenCode'};

/* Popovers. Trigger: [data-pop="id"]. Menus: role=menu with [role=menuitem*] children get ↑/↓/Home/End/Enter/Esc. */
let openPop=null,openTrig=null;
function closePops(ret){if(openPop){openPop.hidden=true;if(openTrig){openTrig.setAttribute('aria-expanded','false');if(ret)openTrig.focus()}}openPop=null;openTrig=null}
function openPopFor(trig,pop,focusFirst){closePops();pop.hidden=false;openPop=pop;openTrig=trig;trig.setAttribute('aria-expanded','true');if(pop.onopen)pop.onopen();if(focusFirst){const items=menuItems(pop);(items.find(i=>i.getAttribute('aria-checked')==='true')||items[0]||pop.querySelector('button,input,select,textarea,[tabindex]'))?.focus()}}
function menuItems(pop){return $$('[role^="menuitem"],[role="option"]',pop).filter(x=>x.offsetParent!==null&&x.getAttribute('aria-disabled')!=='true')}
function togglePop(trig,focusFirst){const pop=document.getElementById(trig.dataset.pop);if(!pop)return;if(openPop===pop){closePops(true)}else openPopFor(trig,pop,focusFirst)}
document.addEventListener('click',e=>{if(!document.contains(e.target))return;const t=e.target.closest('[data-pop]');if(t){e.preventDefault();togglePop(t,e.detail===0);return}if(openPop&&!openPop.contains(e.target))closePops()});
document.addEventListener('keydown',e=>{
  if(!openPop)return;
  if(e.key==='Escape'){e.preventDefault();closePops(true);return}
  if(!openPop.contains(document.activeElement))return;
  const items=menuItems(openPop);if(!items.length)return;const i=items.indexOf(document.activeElement);
  if(e.key==='ArrowDown'){e.preventDefault();items[(i+1)%items.length].focus()}
  else if(e.key==='ArrowUp'){e.preventDefault();items[(i-1+items.length)%items.length].focus()}
  else if(e.key==='Home'){e.preventDefault();items[0].focus()}
  else if(e.key==='End'){e.preventDefault();items[items.length-1].focus()}
});
document.addEventListener('keydown',e=>{const t=e.target.closest&&e.target.closest('[data-pop]');if(t&&(e.key==='ArrowDown'||e.key==='ArrowUp')&&!openPop){e.preventDefault();togglePop(t,true)}});

/* Announcer: a live region (what VoiceOver/Narrator says) mirrored into a visible caption for review. */
function announce(text){const live=$('#live');if(live){live.textContent='';setTimeout(()=>live.textContent=text,30)}const cap=$('#a11ytxt');if(cap){cap.textContent='“'+text+'”';cap.parentElement.animate?.([{opacity:.4},{opacity:1}],{duration:250})}}

/* Disclosure lines: [data-disc] toggles next .tbody */
function wireDisclosures(root=document){$$('[data-disc]',root).forEach(b=>{if(b._w)return;b._w=1;b.setAttribute('aria-expanded',b.getAttribute('aria-expanded')||'false');b.onclick=()=>{const body=document.getElementById(b.dataset.disc);const o=b.getAttribute('aria-expanded')!=='true';b.setAttribute('aria-expanded',o);if(body)body.hidden=!o}})}

/* Live clocks: [data-tick="seconds"] counts up m:ss; [data-down="seconds"] counts down to 0 */
const fmt=s=>Math.floor(s/60)+':'+String(s%60).padStart(2,'0');
setInterval(()=>{$$('[data-tick]').forEach(el=>{if(el.dataset.paused)return;const v=+el.dataset.tick+1;el.dataset.tick=v;el.textContent=fmt(v)});$$('[data-down]').forEach(el=>{let v=+el.dataset.down;v=v<=1?+el.dataset.reset||8:v-1;el.dataset.down=v;el.textContent=v+'s'})},1000);

function fillIcons(r=document){$$('[data-ic]',r).forEach(e=>{e.outerHTML=IC[e.dataset.ic]})}
