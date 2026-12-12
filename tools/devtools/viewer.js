'use strict';

const $ = id => document.getElementById(id);
const kinds = 'Box Text Image Icon Input TextArea Scroll List Canvas Spacer Divider Overlay Slot Sizer Audio Video Scene Score Math'.split(' ');
const integer = n => Number.isSafeInteger(n) && n >= 0;
const identity = id => typeof id === 'string' && /^\d{1,5}:\d{1,10}$/.test(id)
  && +id.split(':')[0] <= 65535 && +id.split(':')[1] <= 4294967295;

// The file is untrusted. Only numeric identifiers and known enum names can
// appear in generated Rust. No text from a recording becomes HTML.
function valid(f) {
  return f && typeof f.session === 'string' && /^\d+-\d+$/.test(f.session)
    && [f.ms, f.us, f.layouts, f.total, f.omitted, f.width, f.height].every(integer)
    && Array.isArray(f.events) && f.events.length <= 64
    && f.events.every(e => typeof e === 'string' && /^[a-zA-Z0-9 ]{1,100}$/.test(e))
    && Array.isArray(f.nodes) && f.nodes.length <= 1024 && f.nodes.length <= f.total
    && f.nodes.every(n => n && identity(n.id) && identity(n.parent) && kinds.includes(n.kind)
      && [n.style, n.props, n.handlers].every(integer) && typeof n.focus === 'boolean'
      && (n.rect === null || (Array.isArray(n.rect) && n.rect.length === 4
        && n.rect.every(v => Number.isInteger(v) && v >= -2147483648 && v <= 2147483647))));
}

function demo() {
  const events = [['in Batch 8'], ['PointerDown', 'PointerUp'], ['Text', 'out Change 3'], ['in Batch 5'], ['Key'], ['in Batch 2']];
  return events.map((actions, i) => {
    const open = i === 3 || i === 4;
    const nodes = [];
    function add(id, kind, parent, rect, focus = false) {
      nodes.push({id:'0:'+id, parent:'0:'+parent, kind, rect, focus, style:id, props:2, handlers:kind === 'Input' ? 1 : 0});
    }
    add(1, 'Box', 0, [0,0,440,300]);
    add(2, 'Text', 1, [24,24,128,20]);
    add(3, 'Input', 1, [24,58,392,44], i > 0 && i !== 4);
    add(4, 'Box', 1, [24,open ? 236 : 126,108,38]);
    if (open) {
      add(5, 'Overlay', 1, [24,108,392,108]);
      add(6, 'Text', 5, [38,124,320,26], i === 4);
      add(7, 'Text', 5, [38,166,269,26]);
    }
    return {ms:i*700, us:[4170,330,690,6930,2180,1100][i], layouts:+(i !== 1), width:440, height:300,
      nodes, events:actions, total:nodes.length, omitted:0};
  });
}

let sessions = [{name:'Demo · Tag suggestions', frames:demo()}];
let current = sessions[0], index = 3, selected = '0:3', pinned, timer, warning = '';
const frame = () => current.frames[index];
const nodeAt = (f,id) => f?.nodes.find(n => n.id === id);
const reference = () => pinned?.frame || current.frames[index-1];
function changed(n, old) {
  return !old || n.kind !== old.kind || n.parent !== old.parent || n.style !== old.style ||
    n.focus !== old.focus || n.props !== old.props || n.handlers !== old.handlers || String(n.rect) !== String(old.rect);
}

async function load(files) {
  stop();
  if (files.reduce((sum,f) => sum + f.size, 0) > 48*1024*1024) {
    $('notice').textContent = 'Select up to 48 MiB of traces at once.';
    return;
  }
  const found = [];
  let skipped = 0, limited = false;
  for (const file of files) {
    const groups = new Map();
    for (const line of (await file.text()).split(/\r?\n/)) {
      if (!line.startsWith('EUI-DT1 ')) continue;
      if (line.startsWith('EUI-DT1 limit ')) { limited = true; continue; }
      let f;
      try { f = JSON.parse(line.slice(8)); } catch { skipped++; continue; }
      if (!valid(f)) { skipped++; continue; }
      if (!groups.has(f.session)) groups.set(f.session, {name:file.name+' · '+f.session, frames:[]});
      groups.get(f.session).frames.push(f);
    }
    found.push(...groups.values());
  }
  if (!found.length) {
    $('notice').textContent = 'No valid EUI-DT1 frames. The previous session is still open.';
    return;
  }
  warning = [limited && 'Recording reached its size limit.', skipped && skipped+' malformed frames skipped.'].filter(Boolean).join(' ');
  sessions = found;
  pinned = null;
  options();
  switchTo(0);
}

function options() {
  $('sessions').replaceChildren(...sessions.map((s,i) => new Option(s.name, i)));
}
function switchTo(i) {
  stop();
  current = sessions[i];
  selected = pinned?.id;
  $('search').value = '';
  show(Math.max(0, current.frames.findIndex(f => f.nodes.length)));
}

function selectNode(id) {
  selected = id;
  redraw();
  $('rows').querySelector('[aria-pressed=true]')?.scrollIntoView({block:'nearest'});
}
function show(i) {
  index = Math.max(0, Math.min(i, current.frames.length - 1));
  if (!selected) selected = (frame().nodes.find(n => n.focus) || frame().nodes[0])?.id;
  redraw();
}
function drawTree(old) {
  const f = frame(), filter = $('search').value.toLowerCase();
  const depths = new Map();
  const list = document.createDocumentFragment();
  const screen = $('screen');
  screen.replaceChildren();
  screen.setAttribute('viewBox', '0 0 '+Math.max(f.width,1)+' '+Math.max(f.height,1));
  let outline;
  for (const n of f.nodes) {
    const depth = (depths.get(n.parent) ?? -1) + 1;
    depths.set(n.id, depth);
    const delta = reference() && changed(n,old.get(n.id));
    if ((n.kind+' '+n.id).toLowerCase().includes(filter)) {
      const row = document.createElement('button');
      row.style.paddingLeft = (12+Math.min(9,depth)*12)+'px';
      row.setAttribute('aria-pressed', n.id === selected);
      const mark = document.createElement('span');
      mark.className = n.focus ? 'focus' : 'delta';
      mark.textContent = n.focus ? '●' : delta ? '◆' : '·';
      const id = document.createElement('small');
      id.textContent = n.id;
      row.append(mark, n.kind, id);
      row.onclick = () => selectNode(n.id);
      list.append(row);
    }
    if (!n.rect || n.rect[2] <= 0 || n.rect[3] <= 0) continue;
    const rect = document.createElementNS(screen.namespaceURI, 'rect');
    ['x','y','width','height'].forEach((a,i) => rect.setAttribute(a,n.rect[i]));
    if (delta) rect.classList.add('changed');
    if (n.focus) rect.classList.add('focus');
    if (n.id === selected) {
      rect.classList.add('selected');
      outline = rect.cloneNode();
      outline.setAttribute('class','outline');
    }
    rect.onclick = () => selectNode(n.id);
    screen.append(rect);
  }
  if (outline) screen.append(outline);
  $('rows').replaceChildren(list);
}

function assertion(n) {
  const ids = n.id.split(':').map(Number).join(', ');
  const lines = [
    'let ix = d.session().lookup_in('+ids+').expect("missing node");',
    'assert_eq!(d.session().node(ix).unwrap().kind, eui_proto::NodeKind::'+n.kind+');',
    'assert'+(n.focus ? '_eq' : '_ne')+'!(d.focused(), Some(ix));'
  ];
  if (n.rect) {
    lines.push('let r = d.layout().rect(ix).expect("missing layout");',
      'assert_eq!([r.x, r.y, r.w, r.h].map(|v| v.round() as i32), ['+n.rect.join(', ')+']);');
  } else lines.push('assert!(d.layout().rect(ix).is_none());');
  return lines.join('\n');
}

function inspect(n, old) {
  const panel = $('details');
  $('assertion').parentElement.hidden = !n;
  if (!n) {
    panel.textContent = selected ? selected+' is absent from this snapshot.' : 'No components in this frame.';
    return;
  }
  $('assertion').value = assertion(n);
  const title = document.createElement('strong');
  title.textContent = n.kind+' · '+n.id;
  const dl = document.createElement('dl');
  function detail(label, value) {
    const key = document.createElement('dt'), data = document.createElement('dd');
    key.textContent = label;
    const before = old && value(old), now = value(n);
    if (old && before !== now) data.className = 'delta';
    data.textContent = data.className ? before+' → '+now : now;
    dl.append(key,data);
  }
  detail('Parent', x => x.parent === '0:0' ? 'Root' : x.parent);
  detail('Position', x => x.rect ? x.rect.slice(0,2).join(', ') : '—');
  detail('Size', x => x.rect ? x.rect.slice(2).join(' × ') : '—');
  detail('Focus', x => x.focus ? 'Yes' : 'No');
  detail('Style ID', x => x.style);
  detail('Props / handlers', x => x.props+' / '+x.handlers);
  panel.replaceChildren(title,dl);
}

function chart() {
  const canvas = $('chart'), frames = current.frames;
  canvas.width = canvas.clientWidth;
  const ctx = canvas.getContext('2d'), step = canvas.width/frames.length;
  const peak = frames.reduce((p,f) => Math.max(p,f.us),1);
  frames.forEach((f,i) => {
    ctx.fillStyle = i === index ? '#72e6c1' : f.us > 16667 ? '#ffc372' : '#536987';
    const h = Math.max(3,Math.round(56*f.us/peak));
    ctx.fillRect(Math.floor(i*step),58-h,Math.max(1,step-2),h);
  });
}
function redraw() {
  const f = frame(), ref = reference(), old = new Map(ref?.nodes.map(n => [n.id,n]));
  const truncated = f.total > f.nodes.length;
  $('notice').textContent = [warning, !f.session && 'Sample trace · Open a local EUI-DT1 file to inspect your app. Files stay on this device.',
    truncated && 'Partial tree · '+f.nodes.length+' of '+f.total+' nodes', f.omitted && f.omitted+' events omitted'].filter(Boolean).join(' ');
  $('count').textContent = f.total;
  $('size').textContent = f.width+' × '+f.height+' px';
  drawTree(old);
  inspect(nodeAt(f,selected),old.get(selected));
  $('eventCount').textContent = f.events.length;
  $('events').replaceChildren(...f.events.map(e => {
    const row = document.createElement('div');
    row.textContent = e.replace(/^in /,'↓ ').replace(/^out /,'↑ ');
    return row;
  }));
  if (!f.events.length) $('events').textContent = 'No events';
  $('position').textContent = (index+1)+' / '+current.frames.length;
  $('time').textContent = '+'+f.ms+' ms';
  $('seek').max = current.frames.length-1;
  $('seek').value = index;
  $('back').disabled = index === 0;
  $('next').disabled = index === current.frames.length-1;
  $('play').disabled = current.frames.length < 2;
  $('pin').textContent = pinned ? 'Unpin #'+pinned.number : 'Pin frame';
  $('pin').title = pinned?.name || 'Keep this reference while changing frames or sessions';
  $('perf').textContent = 'Driver paint '+(f.us/1000).toFixed(2)+' ms · Layouts '+f.layouts;
  const ids = new Set(f.nodes.map(n => n.id));
  const removed = ref?.nodes.filter(n => !ids.has(n.id)).length || 0;
  const diffs = f.nodes.filter(n => changed(n,old.get(n.id))).length + removed;
  $('comparison').textContent = ref ? (pinned ? 'vs '+pinned.name+' #'+pinned.number : 'vs previous')+' · '+diffs+' nodes changed · '+((f.us-ref.us)/1000).toFixed(2)+' ms' : '';
  chart();
}

function stop() {
  clearTimeout(timer);
  timer = null;
  $('play').textContent = 'Play';
}
function schedule() {
  const next = current.frames[index+1];
  if (!next) return stop();
  timer = setTimeout(() => { show(index+1); schedule(); }, Math.max(16,Math.min(2000,next.ms-frame().ms)));
}
$('play').onclick = () => {
  if (timer) return stop();
  if (!current.frames[index+1]) show(0);
  $('play').textContent = 'Pause';
  schedule();
};
$('pin').onclick = () => {
  pinned = pinned ? null : {frame:frame(), id:selected, number:index+1, name:current.name};
  redraw();
};
$('back').onclick = () => { stop(); show(index-1); };
$('next').onclick = () => { stop(); show(index+1); };
$('seek').oninput = e => { stop(); show(+e.target.value); };
$('chart').onclick = e => { stop(); show(Math.floor(e.offsetX/e.currentTarget.clientWidth*current.frames.length)); };
$('sessions').onchange = e => switchTo(+e.target.value);
$('search').oninput = redraw;
$('open').onclick = () => $('file').click();
$('file').onchange = async e => {
  const files = Array.from(e.target.files);
  e.target.value = '';
  if (!files.length) return;
  try { await load(files); } catch { $('notice').textContent = 'Could not read the selected files.'; }
};
window.onresize = chart;
options();
redraw();
