'use strict';
const $ = (s, from = document) => from.querySelector(s);
const all = (s, from = document) => [...from.querySelectorAll(s)];
const copy = (v) => JSON.parse(JSON.stringify(v));
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

// The address carries a ticket that works once. It is exchanged for a secret, which survives
// loading the page again but not closing it.
let secret = sessionStorage.getItem('secret');
let state, draft;
let lost = false;

async function call(name, body = {}, keepalive = false) {
  let response;
  try {
    response = await fetch('/api/' + name, {
      method: 'POST', body: JSON.stringify(body), keepalive,
      headers: { 'x-dictate': secret ?? 'open' },
    });
  } catch {
    gone();
    throw new Error('The settings program has ended.');
  }
  if (response.status === 403) {
    gone();
    throw new Error('This address was already used.');
  }
  const answer = await response.json();
  if (!response.ok) throw new Error(answer.error);
  return answer;
}

function gone() {
  if (lost) return;
  lost = true;
  $('main').hidden = $('#bar').hidden = true;
  $('#start').hidden = $('#running').hidden = true;
  $('#gone').textContent = 'This page is no longer connected. Run "dictate settings" again.';
  $('#gone').hidden = false;
}

function icon(name) {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('class', 'icon');
  svg.setAttribute('aria-hidden', 'true');
  svg.append(document.createElementNS(ns, 'use'));
  svg.firstChild.setAttribute('href', '#i-' + name);
  return svg;
}

function make(tag, props = {}, ...children) {
  const el = Object.assign(document.createElement(tag), props);
  el.append(...children);
  return el;
}

// The recording indicator, standing still.
function ribbon() {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = $('#ribbon');
  const warm = document.createElementNS(ns, 'linearGradient');
  warm.id = 'warm';
  warm.setAttribute('gradientUnits', 'userSpaceOnUse');
  warm.setAttribute('x2', 300);
  for (const [at, colour] of [[0, '#ff4a3d'], [0.35, '#f2447a'], [0.6, '#ff6a3a'], [1, '#ffa62e']]) {
    const stop = document.createElementNS(ns, 'stop');
    stop.setAttribute('offset', at);
    stop.setAttribute('stop-color', colour);
    warm.append(stop);
  }
  svg.append(warm);
  for (let k = 0; k < 12; k++) {
    const s = k / 5.5 - 1;
    let d = '';
    for (let x = 0; x <= 300; x += 4) {
      const u = x / 150 - 1;
      const twist = 1.15 + 0.75 * Math.sin(u * 2.6);
      const y = 30 - 26 * (1 - u * u) ** 1.25 * Math.sin(u * 4.6 + s * twist);
      d += (x ? 'L' : 'M') + x + ' ' + y.toFixed(1);
    }
    const path = document.createElementNS(ns, 'path');
    path.setAttribute('d', d);
    svg.append(path);
  }
}

const languageName = (() => {
  const names = new Intl.DisplayNames(['en'], { type: 'language' });
  return (code) => { try { return names.of(code); } catch { return code; } };
})();

function get(path) {
  return path.split('.').reduce((at, part) => at?.[part], draft);
}

function set(path, value) {
  const parts = path.split('.');
  const last = parts.pop();
  parts.reduce((at, part) => at[part], draft)[last] = value;
  changed();
}

function options(select, entries, chosen) {
  select.replaceChildren(...entries.map(([value, text]) => make('option', { value, textContent: text })));
  select.value = chosen;
}

function showLanguages() {
  $('#languages').replaceChildren(...draft.languages.map((code) => {
    const remove = make('button', { type: 'button', ariaLabel: 'Remove ' + languageName(code) }, icon('x'));
    remove.onclick = () => {
      draft.languages = draft.languages.filter((l) => l !== code);
      showLanguages();
      changed();
      $('#add-language').focus();
    };
    return make('li', {}, languageName(code), remove);
  }));
  const rest = state.languages.filter((l) => !draft.languages.includes(l))
    .map((l) => [l, languageName(l)]).sort((a, b) => a[1].localeCompare(b[1]));
  options($('#add-language'), [['', 'Add a language'], ...rest], '');
}

function addReplacement(from = '', to = '') {
  const update = () => {
    draft.replacements = Object.fromEntries(all('#replacements li')
      .map((li) => all('input', li).map((i) => i.value.trim())).filter(([f]) => f));
    changed();
  };
  const remove = make('button', { type: 'button', ariaLabel: 'Remove this replacement' }, icon('trash'));
  const li = make('li', {},
    make('input', { value: from, ariaLabel: 'Heard', placeholder: 'cloud code', oninput: update }),
    make('input', { value: to, ariaLabel: 'Typed', placeholder: 'Claude Code', oninput: update }), remove);
  remove.onclick = () => { li.remove(); update(); $('#add-replacement').focus(); };
  $('#replacements').append(li);
  return li;
}

function changed() {
  const cloud = draft.engine !== 'local';
  $('#fallback-row').hidden = !cloud;
  const known = state.suggestions.find((s) => s.keys === draft.hotkey);
  $('#hotkey-why').textContent = known ? known.why[0].toUpperCase() + known.why.slice(1) + '.'
    : 'One key or a combination, for example ctrl+alt+space.';
  const wanted = draft.local.model === 'auto' ? state.model : draft.local.model;
  const model = state.models.find((m) => m.name === wanted);
  const fresh = same(draft.languages, state.config.languages) && same(draft.local, state.config.local);
  $('#model-note').textContent = !fresh || !model ? 'A missing model is downloaded when you save.'
    : `${model.name}: ${model.installed ? 'ready' : model.megabytes + ' MB, downloaded once when you save or start'}. Licence: ${model.licence}.`;
  const dirty = !same(draft, state.config) || Object.keys(newKeys()).length > 0;
  $('#bar').hidden = !dirty || lost;
  if (dirty) message('Not saved yet.');
}

function message(text, bad = false) {
  const p = $('#bar p');
  p.textContent = text;
  p.className = bad ? 'bad note' : '';
}

function tag(name, text, on) {
  const el = $(`[data-tag="${name}"]`);
  el.textContent = text;
  el.className = on ? 'tag on' : 'tag';
}

function newKeys() {
  return Object.fromEntries(all('.key').map((box) => [box.dataset.key, $('input', box).value.trim()]).filter(([, k]) => k));
}

function showKeys(notes = {}) {
  for (const box of all('.key')) {
    const has = state.keys[box.dataset.key];
    $('[data-remove]', box).hidden = !has;
    $('input', box).placeholder = has ? 'Stored. Paste another to replace it' : 'Paste your key';
    const note = notes[box.dataset.key];
    $('.note', box).textContent = note?.text ?? '';
    $('.note', box).className = note?.ok ? 'good note' : 'bad note';
  }
  for (const name of ['elevenlabs', 'soniox', 'openai']) {
    tag(name, state.keys[name] ? 'Key stored' : 'Needs a key', state.keys[name]);
  }
  tag('local', 'No key needed', false);
  const c = state.config.cleanup;
  tag('cleanup', c.hotkey && c.url && c.model ? 'On: ' + c.hotkey : 'Off', c.hotkey && c.url && c.model);
}

function showRunning(running) {
  $('#running').textContent = running ? 'Running' : 'Not running';
  $('#running').className = running ? 'status on' : 'status';
  $('#start').hidden = running;
}

function show(fresh) {
  state = fresh;
  draft = copy(state.config);
  options($('#local-model'), [['auto', 'Best for your languages'], ...state.models.map((m) => [m.name, `${m.name} (${m.megabytes} MB)`])], draft.local.model);
  const mics = state.microphones.map((m) => [m, m]);
  if (draft.microphone && !state.microphones.includes(draft.microphone)) mics.push([draft.microphone, draft.microphone + ' (not connected)']);
  options($('#microphone'), [['', 'System default'], ...mics], draft.microphone ?? '');
  $('#hotkeys').replaceChildren(...state.suggestions.map((s) => make('option', { value: s.keys, label: s.why })));
  for (const radio of all('[name=engine]')) radio.checked = radio.value === draft.engine;
  for (const el of all('[data-path]')) {
    const value = get(el.dataset.path);
    if (el.type === 'checkbox') el.checked = el.dataset.path === 'fallback' ? value === 'local' : value;
    else if (el.tagName !== 'SELECT') el.value = value ?? '';
  }
  $('#vocabulary').value = draft.vocabulary.join('\n');
  for (const box of all('.key')) $('input', box).value = '';
  $('#replacements').replaceChildren();
  for (const [from, to] of Object.entries(draft.replacements)) addReplacement(from, to);
  $('#version').textContent = 'dictate-anything ' + state.version;
  showLanguages();
  showKeys(state.notes);
  $('#gone').textContent = state.warning ?? '';
  $('#gone').hidden = !state.warning;
  showRunning(state.running);
  changed();
}

// Nothing can be changed while something is saved, or the answer would overwrite it.
let working = false;
async function busy(button, work) {
  if (working) return;
  const block = (on) => {
    working = on;
    for (const el of [$('header'), $('main')]) el.inert = on;
    for (const el of [button, $('#save'), $('#discard')]) el.disabled = on;
  };
  block(true);
  try { await work(); } finally { block(false); button.focus(); }
}

// Only what differs, also inside a group. Replacements always go as a whole.
function difference(now, before) {
  const group = (v, k) => v && typeof v === 'object' && !Array.isArray(v) && k !== 'replacements';
  return Object.fromEntries(Object.entries(now).filter(([k, v]) => !same(v, before[k]))
    .map(([k, v]) => [k, group(v, k) ? difference(v, before[k]) : v]));
}

let watching = false;
async function alive() {
  if (lost) return;
  const now = await call('alive').catch(() => null);
  if (!now) return;
  showRunning(now.running);
  const d = now.download;
  const box = $('#progress');
  box.hidden = !d || (d.done && !watching);
  if (!d) return;
  $('progress', box).value = d.percent;
  $('progress', box).hidden = d.done || !!d.error;
  $('span', box).textContent = d.error ? 'The download failed: ' + d.error
    : d.done ? `${d.name} is ready.` : `Downloading ${d.name}: ${d.percent}%`;
  $('span', box).className = d.error ? 'bad note' : '';
  const active = !d.done && !d.error;
  if (active) {
    watching = true;
    setTimeout(alive, 700);
  } else if (d.done && watching && same(draft, state.config)) {
    state.models.find((m) => m.name === d.name).installed = true;
    changed();
  }
}

function connect() {
  document.addEventListener('input', (e) => {
    const { path } = e.target.dataset;
    if (e.target.name === 'engine') { draft.engine = e.target.value; changed(); }
    if (!path) return;
    let { value } = e.target;
    if (path === 'fallback') value = e.target.checked ? 'local' : null;
    else if (e.target.type === 'checkbox') value = e.target.checked;
    else value = value.trim() || (/^(microphone|cleanup)/.test(path) ? null : '');
    set(path, value);
  });
  $('#vocabulary').addEventListener('input', (e) => {
    draft.vocabulary = e.target.value.split('\n').map((l) => l.trim()).filter(Boolean);
    changed();
  });
  $('#add-language').onchange = (e) => {
    if (!e.target.value) return;
    draft.languages.push(e.target.value);
    showLanguages();
    changed();
  };
  $('#add-replacement').onclick = () => $('input', addReplacement()).focus();
  $('#discard').onclick = () => show(state);
  $('#save').onclick = (e) => busy(e.currentTarget, async () => {
    const keys = newKeys();
    message(Object.keys(keys).length ? 'Saving, and asking the service about the key…' : 'Saving…');
    const changes = difference(draft, state.config);
    try {
      show(await call('save', { config: changes, keys }));
      alive();
    } catch (error) { message(error.message, true); }
  });
  $('#start').onclick = (e) => busy(e.currentTarget, async () => {
    const mine = draft;
    try {
      state.running = (await call('start')).running;
      draft = mine;
      showRunning(state.running);
      alive();
    } catch (error) { $('#running').textContent = error.message; }
  });
  $('#check').onclick = (e) => busy(e.currentTarget, async () => {
    const list = $('#checks');
    list.replaceChildren(make('li', { textContent: 'Checking…' }));
    try {
      const seen = new Map();
      list.replaceChildren(...(await call('check')).map((c) => {
        const text = make('div', {}, make('b', { textContent: c.name }), make('small', { textContent: c.detail }));
        if (c.fix) {
          if (seen.has(c.fix)) text.append(make('small', { textContent: 'Same fix as ' + seen.get(c.fix) + '.' }));
          else text.append(make('pre', { textContent: c.fix, tabIndex: 0 }));
          if (!seen.has(c.fix)) seen.set(c.fix, c.name);
        }
        return make('li', { className: c.ok ? '' : 'bad' }, icon(c.ok ? 'ok' : 'x'), text);
      }));
    } catch (error) { list.replaceChildren(make('li', { className: 'bad', textContent: error.message })); }
  });
  for (const box of all('.key')) {
    $('input', box).oninput = changed;
    $('input', box).onkeydown = (e) => { if (e.key === 'Enter') $('#save').click(); };
    $('[data-remove]', box).onclick = (e) => busy(e.currentTarget, async () => {
      try {
        const fresh = await call('save', { config: {}, keys: { [box.dataset.key]: null } });
        state.keys = fresh.keys;
        showKeys(fresh.notes);
      } catch (error) { showKeys({ [box.dataset.key]: { text: error.message } }); }
    });
  }
  $('#groq').onclick = () => {
    const values = { hotkey: draft.cleanup.hotkey ?? 'f9', url: 'https://api.groq.com/openai/v1', model: 'openai/gpt-oss-20b' };
    for (const [name, value] of Object.entries(values)) {
      $('#cleanup-' + name).value = value;
      set('cleanup.' + name, value);
    }
    $('#key-cleanup').focus();
  };
  setInterval(alive, 20000);
  addEventListener('pagehide', () => { if (!lost) call('close', {}, true).catch(() => {}); });
  addEventListener('pageshow', (e) => { if (e.persisted) location.reload(); });
  addEventListener('beforeunload', (e) => { if (!lost && !$('#bar').hidden) e.preventDefault(); });
}

(async () => {
  ribbon();
  const ticket = location.hash.slice(1);
  history.replaceState(null, '', '/');
  try {
    if (ticket) {
      secret = null;
      ({ secret } = await call('open', { ticket }));
      sessionStorage.setItem('secret', secret);
    }
    show(await call('state'));
  } catch (error) {
    if (!lost) { $('#gone').textContent = error.message; $('#gone').hidden = false; }
    return;
  }
  connect();
  $('main').hidden = false;
  alive();
})();
