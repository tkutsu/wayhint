// Wayhint Settings: the page. It holds every setting as "table.key" in
// `st`, saves each change through the window's `save` command (which has
// wayhint check the file first), and draws wayhint with the values being
// edited. Opened in a plain browser it runs on sample data instead.
{
const $ = s => document.querySelector(s);
const esc = s => String(s).replace(/[&<>"']/g, c => ({'&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'}[c]));
const clone = v => JSON.parse(JSON.stringify(v));
const P9 = ['top-left', 'top', 'top-right', 'left', 'center', 'right', 'bottom-left', 'bottom', 'bottom-right'];
const halves = p => { const i = P9.indexOf(p); return [i % 3, Math.floor(i / 3)]; };
// A sequential ramp, light to dark, from the dataviz palette. Tag order is
// a magnitude, so the keyboard preview is a heatmap: the first letters take
// the strongest step (darkest on light, lightest on dark) and the last fade
// toward the surface. The five lightest steps take dark text, the rest white
// (APCA).
const HEAT = ['#cce3fd', '#b6d5f8', '#9dc8f7', '#84b9f3', '#6aabf1', '#519ced', '#338ced', '#257de0', '#2370cd', '#1b64be', '#1757ac', '#0f4a96', '#0e3d7e'];
const heatInk = i => i < 5 ? '#1d1d1f' : '#fff';
// The ramp left to right, most used first, as the alphabet's scale draws it.
const RAMP = `linear-gradient(90deg,${HEAT.map((_, i) => `light-dark(${HEAT[12 - i]},${HEAT[i]})`).join()})`;
// A segmented control's sliding selection: segment `i` of `n`.
const thumb = (i, n) => `--i:${Math.max(i, 0)};--n:${n};--on:${i < 0 ? 0 : 1}`;
const SWATCHES = ['#ffd60a', '#ff9f0a', '#ff453a', '#ff375f', '#bf5af2', '#0a84ff', '#66d4cf', '#30d158'];
const SWATCH_NAMES = ['Yellow', 'Orange', 'Red', 'Pink', 'Purple', 'Blue', 'Teal', 'Green'];
const P9_NAMES = ['Top left', 'Top', 'Top right', 'Left', 'Centre', 'Right', 'Bottom left', 'Bottom', 'Bottom right'];

// [config key, label, word under its key in the keyboard preview, default,
// what it does, where the label alone doesn't say]
const VERBS = [
  ['left', 'Left click', '', false, ''],
  ['right', 'Right click', 'right', 'R', ''],
  ['middle', 'Middle click', 'middle', 'M', ''],
  ['double', 'Double click', 'double', 'D', ''],
  ['triple', 'Triple click', 'triple', 'T', 'Usually selects a whole line or paragraph.'],
  ['hover', 'Hover', 'hover', 'H', 'Moves the pointer there without clicking.'],
  ['back', 'Back', 'back', 'B', 'Sends the mouse’s Back button there.'],
  ['forward', 'Forward', 'fwd', 'F', 'Sends the mouse’s Forward button there.'],
  ['scroll_up', 'Scroll up', 'scroll', 'PageUp', 'Scrolls the focused window. Hold to keep scrolling.'],
  ['scroll_down', 'Scroll down', 'scroll', 'PageDown', 'Scrolls the focused window. Hold to keep scrolling.'],
  ['drag', 'Drag', 'drag', 'G', 'Holds the button down there; the next hint, match or Enter drops it. Esc cancels.'],
  ['repeat', 'Repeat last', 'repeat', 'Space', 'Does the last action again, on the same spot.'],
  ['help', 'Actions', 'actions', '?', 'Lists every action and its key while Wayhint is open.'],
  ['peek', 'Peek', 'peek', 'P', 'Hold to fade the input box, then the hints, to see what’s under them.'],
  ['settings', 'Settings', 'settings', '/', 'Opens this window while Wayhint is open.'],
  ['all', 'All hints', 'all', 'A', 'In hint mode, shows or hides the hints “Skip controls with text” leaves out, until Wayhint closes.'],
  ['lines', 'Select lines', 'lines', 'L', 'Puts a hint before every line of text. Pick the first line, then the last, or extend with ↑ ↓ and press Enter.'],
  ['close', 'Close', 'close', 'Esc', 'Closes Wayhint without doing anything.'],
];
const TERMINALS = ['kitty', 'foot', 'footclient', 'alacritty', 'ghostty', 'com.mitchellh.ghostty', 'wezterm', 'wezterm-gui', 'org.wezfurlong.wezterm', 'xterm'];
const ICONS = {
  keys: '<rect x="1.5" y="4" width="13" height="8.5" rx="1.8"/><path d="M4.2 6.8h.01M6.8 6.8h.01M9.2 6.8h.01M11.8 6.8h.01M5 9.8h6"/>',
  hints: '<rect x="2" y="4" width="12" height="8" rx="2"/><path d="M6 10.2l2-4.6 2 4.6M6.8 8.7h2.4"/>',
  words: '<circle cx="7" cy="7" r="4.3"/><path d="M10.2 10.2L14 14"/>',
  input: '<rect x="1.5" y="4.5" width="13" height="7" rx="3.5"/><path d="M6 6.4v3.2"/><circle cx="4" cy="8" r=".4"/>',
  pointer: '<path d="M4.5 2.5v10l2.7-2.5 1.8 3.9 1.5-.7-1.8-3.9H12z"/>',
  advanced: '<path d="M2.5 4.5h11M2.5 8h11M2.5 11.5h11"/><circle cx="5.5" cy="4.5" r="1.5" style="fill:var(--t)"/><circle cx="10.5" cy="8" r="1.5" style="fill:var(--t)"/><circle cx="6.5" cy="11.5" r="1.5" style="fill:var(--t)"/>',
  apps: '<circle cx="8" cy="8" r="5.8"/><path d="M3.9 3.9l8.2 8.2"/>',
  a11y: '<circle cx="8" cy="3.3" r="1.3"/><path d="M3 6.2h10M8 6.2v3.6M8 9.8l-2.4 4.2M8 9.8l2.4 4.2"/>',
};

// The panes. Each row's `d` is a fallback: the defaults file wins; `sub`
// is the line under its label that says what it does.
const SECTIONS = [
{id: 'a11y', name: 'Accessibility', tile: '#007aff', desc: 'Apps that share their controls get exact hints and find mode.', groups: []},
{id: 'keys', name: 'Keys', tile: '#8e8e93', gap: 1, desc: 'The letters hints are made of, and a key for each action.', groups: [
  {title: 'Hint letters', rows: [
    {k: 'keys.alphabet', label: 'Alphabet', t: 'text', mono: 1, wide: 1, scale: 1, d: 'fjdkslaghrueiwoqptyvmcxzbn'},
    {k: 'keys.default_action', label: 'Default action', t: 'sel', d: 'left', o: [['left', 'Left click'], ['right', 'Right click'], ['middle', 'Middle click'], ['double', 'Double click'], ['triple', 'Triple click'], ['hover', 'Hover']],
     sub: 'What a hint does when you type it without an action key first.'}]},
  {title: 'Actions', note: 'Press an action’s key, then type a hint. To change a key, click it and press the new one; Backspace turns it off. Capital letters mean hold Shift: R is Shift+R.',
   rows: VERBS.map(([n, label, , d, sub]) => ({k: 'keys.' + n, label, t: 'cap', d, sub, nullable: n !== 'close'}))}]},
{id: 'hints', name: 'Hint Mode', tile: '#f5b400', desc: 'A hint on every control. Type its letters to act.', groups: [
  {title: 'Behaviour', rows: [
    {k: 'hints.auto_accept', label: 'Act when a hint is complete', t: 'sw', d: true,
     sub: 'Acts as soon as you finish typing a hint. When off, press Enter to act.'},
    {k: 'hints.window_hint', label: 'Window hint', t: 'sw', d: true,
     sub: 'Gives each window a hint too, so you can switch windows the same way.'},
    {k: 'hints.hide_hidden', label: 'Skip invisible controls', t: 'sw', d: true,
     sub: 'Leaves out controls the app reports as hidden, so no hint points at nothing.'},
    {k: 'hints.skip_findable', label: 'Skip controls with text', t: 'sw', d: true,
     sub: 'Leaves out controls you can reach in find mode, so the rest get shorter hints. Text fields keep theirs.'}]},
  {title: 'Appearance', rows: [
    {k: 'hints.color', label: 'Colour', t: 'color', d: '#ffd60aff',
     sub: 'The letters turn dark or light to stay readable.'},
    {k: 'hints.font', label: 'Font', t: 'text', d: 'sans-serif:bold', list: ['sans-serif:bold', 'sans-serif', 'monospace:bold', 'Inter:bold', 'JetBrains Mono:bold'],
     sub: 'Any installed font. Add :bold for bold, as in Inter:bold.'},
    {k: 'hints.size', label: 'Size', t: 'step', d: 11, min: 7, max: 24,
     sub: 'How big the letters are, in pixels.'},
    {k: 'hints.position', label: 'Position', t: 'anchor', auto: 1, d: 'auto',
     sub: 'Where a hint sits on its control. Auto picks the side that hides the least.'},
    {k: 'hints.offset', label: 'Offset', t: 'offset', d: [0, 0],
     sub: 'Moves every hint right and down by this many pixels. Negative values move it left and up.'}]}]},
{id: 'words', name: 'Find Mode', tile: '#30b0c7', desc: 'Type text you see. Tab switches modes with nothing typed.', groups: [
  {title: 'Matching', rows: [
    {k: 'words.match_start', label: 'Match from', t: 'seg', d: 'word', o: [['word', 'Word'], ['line', 'Line'], ['sentence', 'Sentence']],
     sub: 'Where what you type starts matching: at any word, or only where a line or a sentence starts.'},
    {k: 'words.auto_accept', label: 'Act on a unique match', t: 'sw', d: false,
     sub: 'Acts as soon as one match is left, once you’ve typed three characters.'},
    {k: 'words.drop_no_match', label: 'Ignore keys that match nothing', t: 'sw', d: true,
     sub: 'A typo is dropped and the input box shakes, so you keep your matches.'},
    {k: 'words.icon_names', label: 'Match icon buttons by name', t: 'sw', d: false,
     sub: 'Also finds buttons that show only an icon, by the name the app gives them.'}]},
  {title: 'Appearance', rows: [
    {k: 'words.color', label: 'Colour', t: 'color', d: '#0a84ffff',
     sub: 'The colour of the matches. The selected one is the strongest.'},
    {k: 'words.first_character', label: 'First-letter marks', t: 'seg', d: 'off', o: [['off', 'Off'], ['underline', 'Line'], ['box', 'Box'], ['dot', 'Dot']],
     sub: 'Marks where each word starts while nothing is typed, so you can see what to type.'},
    {k: 'words.cursor', label: 'Pointer lands at', t: 'seg', d: 'center', o: [['start', 'Start'], ['center', 'Center'], ['end', 'End']],
     sub: 'Where on a match the pointer goes when you act on it.'}]}]},
{id: 'input', name: 'Input Box', tile: '#5e5ce6', desc: 'The mode Wayhint opens in, what you type and the match count.', groups: [
  {title: 'Mode', rows: [
    {k: 'input.start', label: 'Open in', t: 'seg', d: 'find', o: [['find', 'Find'], ['hints', 'Hints']],
     sub: 'The mode your Wayhint shortcut opens. Tab switches while it’s open.'}]},
  {title: 'Input box', rows: [
    {k: 'input.visible', label: 'Show input box', t: 'sw', d: true,
     sub: 'Shows the mode and what you type. Turn it off if your bar shows them instead.'},
    {k: 'input.count', label: 'Show match count', t: 'sw', d: true,
     sub: 'Shows which match is selected and how many there are, as in 2 of 5.'},
    {k: 'input.translucent', label: 'Translucent', t: 'sw', d: false,
     sub: 'Lets the desktop show through the box and a drag’s starting point. Turn it on if your compositor blurs behind Wayhint.'},
    {k: 'input.position', label: 'Position', t: 'anchor', d: 'bottom',
     sub: 'Where on the screen the box sits. It moves aside while it covers a match.'},
    {k: 'input.offset', label: 'Offset', t: 'offset', d: [0, 0],
     sub: 'Moves the box right and down by this many pixels. Negative values move it left and up.'}]}]},
{id: 'pointer', name: 'Pointer', tile: '#af52de', desc: 'Where the pointer goes during and after a run.', groups: [
  {title: 'Return', rows: [
    {k: 'pointer.restore_on_action', label: 'Return after each action', t: 'sw', d: false,
     sub: 'Puts the pointer back after each click. Hover stays put; a held button returns once released.'},
    {k: 'pointer.restore_on_exit', label: 'Return when Wayhint exits', t: 'sw', d: false,
     sub: 'Puts the pointer back where it was when Wayhint opened.'},
    {k: 'pointer.move_on_select', label: 'Follow the current match', t: 'sw', d: false,
     sub: 'Moves the pointer to the selected match as you type. When off, it moves only when you act.'}]},
  {title: 'Drag', rows: [
    {k: 'pointer.drag_hand', label: 'Show drag hand', t: 'sw', d: true,
     sub: 'While you drag, a hand stays where the drag started, and a hand caps the selected match.'}]},
  {title: 'Movement', rows: [
    {k: 'pointer.nudge_px', label: 'Arrow step', t: 'range', d: 12, min: 1, max: 50, unit: 'px',
     sub: 'How far one press of an arrow key moves the pointer. Holding an arrow speeds it up.'},
    {k: 'pointer.scroll_steps', label: 'Scroll notches', t: 'step', d: 2, min: 1, max: 12,
     sub: 'How far one PageUp or PageDown scrolls, in mouse-wheel notches.'}]}]},
{id: 'apps', name: 'Excluded Apps', tile: '#ff453a', desc: 'Apps that get no hints and no find matches. Wayhint still opens over them.', groups: [
  {title: 'Games', rows: [
    {k: 'exclude.games', label: 'Games and emulators', t: 'sw', d: true,
     sub: 'No hints on Steam, Proton and Wine games. Emulators such as Dolphin and PCSX2 keep hints on their menus, not on the game.'}]},
  {title: 'Apps', note: 'Select an app and press − or Delete to remove it.', rows: [
    {k: 'exclude.apps', label: 'Excluded apps', t: 'apps', wide: 1, d: [],
     sub: 'These get no hints or find matches, wherever they are on screen.'}]}]},
{id: 'advanced', name: 'Advanced', tile: '#8e8e93', gap: 1, desc: 'How Wayhint reads the screen. Most people never need these.', groups: [
  {title: 'Scanning', rows: [
    {k: 'scan.refresh_ms', label: 'Rescan every', t: 'range', d: 500, min: 0, max: 2000, step: 50, unit: 'ms',
     sub: 'How often Wayhint looks for changes while it’s open. Off reads the screen only after you act.'},
    {k: 'pointer.settle_ms', label: 'Settle time', t: 'range', d: 150, min: 0, max: 1000, step: 10, unit: 'ms',
     sub: 'How long to wait after an action before reading the screen again. Raise it if hints land where things used to be.'},
    {k: 'scan.merge_distance_px', label: 'Merge nearby hints', t: 'range', d: 0, min: 0, max: 40, unit: 'px',
     sub: 'Joins hints closer than this into one, for crowded screens. 0 keeps every hint.'}]},
  {title: 'Apps without accessibility', rows: [
    {k: 'pixels.detector', label: 'Pixel detection', t: 'seg', d: 'full', o: [['full', 'Full'], ['fast', 'Fast'], ['off', 'Off']],
     sub: 'Only for apps that don’t share their controls: Wayhint finds their buttons by looking at the screen. Fast is lighter on the CPU.'}]},
  {title: 'Terminals', note: 'This list replaces the built-in one. Remove every name to turn terminal detection off.', rows: [
    {k: 'pixels.terminal_hint', label: 'Terminal cursor hint', t: 'sw', d: false,
     sub: 'Adds a hint at a terminal’s text cursor.'},
    {k: 'pixels.terminal_processes', label: 'Process names', t: 'tokens', wide: 1, d: TERMINALS,
     sub: 'Apps Wayhint treats as terminals: their lines of text get hints instead of guessed buttons.'}]}]},
];
SECTIONS.forEach(s => s.icon = ICONS[s.id]);
const ROWS = SECTIONS.flatMap(s => s.groups.flatMap(g => g.rows.map(r => (r.sec = s, r))));
const ROW = Object.fromEntries(ROWS.map(r => [r.k, r]));

// State.
const st = Object.fromEntries(ROWS.map(r => [r.k, clone(r.d)]));
const errors = {};        // key -> why wayhint refused it
let path = '', loadError = null, doctor = null, checking = false;
// The pane in the address, else the one open last time, else the first.
const known = id => SECTIONS.some(s => s.id === id) && id;
let cur = known(location.hash.slice(1)) || known(localStorage.getItem('pane')) || SECTIONS[0].id;
let search = '', recording = null, query = 'doc';
const changed = k => JSON.stringify(st[k]) !== JSON.stringify(ROW[k].d);
const matches = (r, q) => [r.label, r.k, r.sub].join(' ').toLowerCase().includes(q);
// A colour in upper case: #FFD60A, with its alpha only if it has one.
const hex = c => (c.slice(7, 9).toLowerCase() === 'ff' ? c.slice(0, 7) : c).toUpperCase();

// The window's commands, or sample data in a plain browser.
const tauri = window.__TAURI__;
const api = tauri ? (cmd, args) => tauri.core.invoke(cmd, args) : async (cmd, args) => DEMO[cmd](args || {});

/* ---------- saving ---------- */
const pending = new Map();
let saveTimer;
function queue(k, soon) {
  pending.set(k, clone(st[k]));
  clearTimeout(saveTimer);
  saveTimer = setTimeout(flush, soon ? 0 : 350);
}
async function flush() {
  if (!pending.size) return;
  const batch = [...pending];
  pending.clear();
  const hadErrors = batch.some(([k]) => errors[k]);
  status('Saving…');
  try {
    await api('save', {changes: batch});
    batch.forEach(([k]) => delete errors[k]);
    status(tauri ? 'Saved' : 'Sample data: nothing is saved');
    if (hadErrors) render();
  } catch (e) {
    batch.forEach(([k]) => errors[k] = String(e));
    status('Couldn’t save. Hover here for why.', true, String(e));
    render();
  }
  nav();
}
function status(text, bad, why) {
  const el = $('#status');
  el.textContent = text;
  el.classList.toggle('bad', !!bad);
  if (why) el.dataset.tip = why; else delete el.dataset.tip;
}

/* ---------- rows ---------- */
const ink = hex => {
  const n = parseInt(hex.slice(1, 7), 16);
  return ((n >> 16 & 255) * .2126 + (n >> 8 & 255) * .7152 + (n & 255) * .0722) / 255 > .55 ? '#1d1d1f' : '#f5f5f7';
};
const cssFont = (pattern, size) => {
  const [family, ...style] = pattern.split(':');
  const stacks = {'sans-serif': 'Inter,system-ui,sans-serif', monospace: 'var(--mono)'};
  return `${/bold/.test(style.join()) ? 700 : 500} ${size}px ${stacks[family] || `"${family}",sans-serif`}`;
};
const percent = r => (st[r.k] - r.min) / (r.max - r.min) * 100 + '%';
const shown = r => r.k === 'scan.refresh_ms' && !st[r.k] ? 'Off' : st[r.k] + ' ' + r.unit;
const domId = k => k.replace('.', '-');

function warning(r) {
  if (errors[r.k]) return errors[r.k];
  const v = st[r.k];
  if (r.k === 'keys.alphabet') {
    if (v.length < 2) return 'Needs at least two letters';
    if (new Set(v).size < v.length) return 'A letter appears twice';
    return null;
  }
  if (r.t !== 'cap' || v === false) return null;
  if (v.length === 1 && v === v.toLowerCase() && st['keys.alphabet'].includes(v)) return 'Types the hint letter ' + v;
  const other = VERBS.find(([n]) => 'keys.' + n !== r.k && st['keys.' + n] === v);
  return other ? 'Also used by ' + other[1] : null;
}
function sub(r) {
  const w = warning(r), v = st[r.k];
  if (w) return `<small class="bad">${esc(w)}</small>`;
  if (r.k === 'keys.alphabet') { const n = st[r.k].length; return `<small>Hints use the letters on the left the most, so put your easiest keys first. ${n} letters make ${n * n} two-letter hints.</small>`; }
  if (r.k === 'exclude.games' && v && openGames().length) return `<small>${r.sub} Open now: ${esc(names(openGames()))}.</small>`;
  return r.sub ? `<small>${r.sub}</small>` : '';
}
function control(r) {
  const v = st[r.k], k = r.k, id = domId(k);
  const pick = (val, label, attrs) => `<button ${attrs} data-set="${k}" data-val="${esc(JSON.stringify(val))}">${label}</button>`;
  switch (r.t) {
  case 'sw': return `<button class="sw" id="${id}" role="switch" aria-checked="${v}" data-set="${k}" data-val="${!v}" aria-label="${r.label}"></button>`;
  case 'seg': return `<div class="seg" role="radiogroup" aria-label="${r.label}" style="${thumb(r.o.findIndex(([o]) => o === v), r.o.length)}">${r.o.map(([o, l]) => pick(o, l, `id="${id}-${o}" role="radio" aria-checked="${v === o}"`)).join('')}</div>`;
  case 'sel': return `<select class="pop" id="${id}" data-in="${k}">${r.o.map(([o, l]) => `<option value="${o}"${o === v ? ' selected' : ''}>${l}</option>`).join('')}</select>`;
  case 'range': return `<div class="rng"><input type="range" id="${id}" min="${r.min}" max="${r.max}" step="${r.step || 1}" value="${v}" data-in="${k}" style="--p:${percent(r)}"><output id="${id}-o">${shown(r)}</output></div>`;
  case 'step': return `<div class="stp"><output>${v}</output><span><button data-step="${k}" data-d="-1" aria-label="Less">−</button><button data-step="${k}" data-d="1" aria-label="More">+</button></span></div>`;
  case 'color': return `<div class="sws">${SWATCHES.map((c, i) => pick(c + 'ff', '', `aria-pressed="${v.slice(0, 7) === c}" style="--c:${c}" aria-label="${SWATCH_NAMES[i]}" data-tip="${SWATCH_NAMES[i]}"`)).join('')}<label class="cust" data-tip="Any colour"><input type="color" id="${id}" value="${v.slice(0, 7)}" data-in="${k}" aria-label="Other colour"></label><span class="hex">${esc(hex(v))}</span></div>`;
  case 'text': return `${r.scale ? `<div class="alpha" style="--n:${v.length};--ramp:${RAMP}">` : ''}<input class="fld${r.mono ? ' mono' : ''}" id="${id}" data-in="${k}" value="${esc(v)}" spellcheck="false" autocomplete="off"${r.list ? ` list="${id}-l"` : ''}>${r.list ? `<datalist id="${id}-l">${r.list.map(o => `<option value="${o}">`).join('')}</datalist>` : ''}${r.scale ? '<div class="scale mono" aria-hidden="true"><span>Used most</span><span>Used least</span></div></div>' : ''}`;
  case 'anchor': return `<div class="anc">${r.auto ? pick('auto', 'Auto', `class="pill" aria-pressed="${v === 'auto'}"`) : ''}<div class="g9${v === 'auto' ? ' dim' : ''}">${P9.map((p, i) => pick(p, '', `aria-pressed="${v === p}" aria-label="${P9_NAMES[i]}" data-tip="${P9_NAMES[i]}"`)).join('')}</div></div>`;
  case 'offset': return `<div class="off">${['→', '↓'].map((a, i) => `<label>${a}<input type="number" id="${id}-${i}" data-in="${k}" data-i="${i}" value="${v[i]}" min="-500" max="500" aria-label="${i ? 'Down' : 'Right'}"></label>`).join('')}</div>`;
  case 'cap': return `<button class="cap${recording === k ? ' rec' : v === false ? ' off' : ''}" id="${id}" data-rec="${k}">${recording === k ? 'Press a key' : v === false ? 'Off' : esc(v)}</button>`;
  case 'apps': return appList(v);
  case 'tokens': return `<div class="toks">${v.map((t, i) => `<span class="tok">${esc(t)}<button data-untoken="${i}" aria-label="Remove ${esc(t)}">×</button></span>`).join('')}<input id="${id}" data-token placeholder="Add…" aria-label="Add a terminal"></div>`;
  }
}
// A value as the control shows it: what Reset goes back to.
function said(r, v) {
  switch (r.t) {
  case 'sw': return v ? 'On' : 'Off';
  case 'seg': case 'sel': return r.o.find(([o]) => o === v)?.[1] ?? v;
  case 'color': return SWATCH_NAMES[SWATCHES.indexOf(v.slice(0, 7))] || hex(v);
  case 'anchor': return v === 'auto' ? 'Auto' : P9_NAMES[P9.indexOf(v)];
  case 'offset': return v[0] || v[1] ? `${v[0]} right, ${v[1]} down` : 'No offset';
  case 'cap': return v === false ? 'Off' : v;
  case 'range': return v + ' ' + r.unit;
  case 'tokens': return plural(v.length, 'name');
  case 'apps': return v.length ? plural(v.length, 'app') : 'no apps';
  default: return String(v);
  }
}
const row = r => `<div class="row${r.wide ? ' col' : ''}"><div class="lab"><label for="${domId(r.k)}">${r.label}</label>${changed(r.k) ? `<button class="rst" data-reset="${r.k}" data-tip="Back to ${esc(said(r, r.d))}">Reset</button>` : ''}${sub(r)}</div><div class="ctl">${control(r)}</div></div>`;
const group = (title, rows, note) => `<h3>${title}</h3><div class="grp">${rows.join('')}</div>${note ? `<p class="note">${note}</p>` : ''}`;
const head = s => `<div class="head"><span class="tile" style="--t:${s.tile}"><svg viewBox="0 0 16 16">${s.icon}</svg></span><div><h1>${s.name}</h1><p>${s.desc}</p></div></div>`;

/* ---------- excluded apps ---------- */
// A list with + and − under it: select a row, then − (or Delete) removes it.
let picked = -1;
const monogram = cls => {
  let h = 0;
  for (const c of cls) h = h * 31 + c.charCodeAt(0) >>> 0;
  return `<span class="mg" style="--c:${SWATCHES[h % SWATCHES.length]}" aria-hidden="true">${esc(appName(cls)[0])}</span>`;
};
const appItem = (cls, attrs, trail = '') => `<button class="it" ${attrs}>${monogram(cls)}<span>${esc(appName(cls))}<small>${esc(cls)}</small></span>${trail}</button>`;
function appList(v) {
  if (picked >= v.length) picked = v.length - 1;
  const items = v.length
    ? v.map((cls, i) => appItem(cls, `role="option" aria-selected="${i === picked}" data-pick="${i}"`)).join('')
    : '<div class="none">No apps excluded</div>';
  return `<div class="lst"><div class="items" role="listbox" aria-label="Excluded apps">${items}</div><div class="bar"><button data-add aria-label="Add an app" data-tip="Add an app">+</button><button data-unpick ${picked < 0 ? 'disabled' : ''} aria-label="Remove the selected app" data-tip="Remove the selected app">−</button></div></div>`;
}
const openGames = () => ok() ? doctor.apps.filter(a => a.game) : [];
function exclude(cls) {
  cls = cls.trim();
  const list = st['exclude.apps'];
  if (!cls || cls.includes('/')) return;
  const at = list.findIndex(c => c.toLowerCase() === cls.toLowerCase());
  picked = at >= 0 ? at : list.length;
  if (at < 0) set('exclude.apps', [...list, cls]); else render();
  $(`[data-pick="${picked}"]`)?.focus();
}
function unexclude(i) {
  const list = [...st['exclude.apps']];
  if (i < 0 || i >= list.length) return;
  list.splice(i, 1);
  picked = Math.min(i, list.length - 1);
  set('exclude.apps', list);
  ($(`[data-pick="${picked}"]`) || $('[data-add]'))?.focus();
}
// The open apps not excluded yet, one click each. A game is already left
// alone while games are.
function openApps() {
  if (!doctor) return '<p class="cap2"><span class="busy"></span> Checking your open apps…</p>';
  if (!ok()) return '<p class="cap2">Wayhint couldn’t check your open apps.</p>';
  const list = st['exclude.apps'].map(c => c.toLowerCase()), seen = new Set();
  const open = doctor.apps.filter(a => !list.includes(a.class.toLowerCase()) && !seen.has(a.class) && seen.add(a.class));
  if (!open.length) return '<p class="cap2">Every open app is excluded already.</p>';
  const item = a => {
    const game = a.game && st['exclude.games'];
    return appItem(a.class, `data-take="${esc(a.class)}"${game ? ' disabled' : ''}`, game ? '<em>Excluded as a game</em>' : '');
  };
  return `<div class="pick">${open.map(item).join('')}</div>`;
}
// The sheet + opens: the open apps, and a field for one that isn't open.
function addApp() {
  const body = `<div id="openApps">${openApps()}</div><label class="addf"><input class="fld mono" id="addName" placeholder="Window class or program name" spellcheck="false" autocomplete="off" aria-label="Window class or program name"></label>`;
  sheet('Add an App', 'Choose an open app, or type the window class or program name of another.', {
    label: 'Add', pri: true, body, focus: '.it:not(:disabled), #sheet #addName',
    run() { exclude($('#addName').value); },
  });
  $('#sheetDone').disabled = true;
}

/* ---------- previews ---------- */
const PREVIEW = {
keys() {
  const letters = st['keys.alphabet'].toLowerCase(), under = {}, named = [];
  const shifted = {'?': '/', ':': ';', '<': ',', '>': '.'};
  VERBS.forEach(([n, label, word]) => {
    const v = st['keys.' + n];
    if (v === false) return;
    if (v.length > 1) named.push([v, label]);
    else (under[shifted[v] || v.toLowerCase()] ??= []).push(word || label);
  });
  const keyboard = ['qwertyuiop', 'asdfghjkl;', 'zxcvbnm,./'].map(line => `<div class="kr">${[...line].map(c => {
    const rank = letters.indexOf(c), dark = Math.round(rank / Math.max(letters.length - 1, 1) * 12), light = 12 - dark;
    const heat = rank < 0 ? '' : ` in" title="${c.toUpperCase()}: hint letter ${rank + 1} of ${letters.length}" style="--hl:${HEAT[light]};--hd:${HEAT[dark]};--kl:${heatInk(light)};--kd:${heatInk(dark)}`;
    return `<div class="kc${heat}">${rank >= 0 ? `<i>${rank + 1}</i>` : ''}${esc(c.toUpperCase())}${under[c] ? `<em>${esc(under[c][0])}</em>` : ''}</div>`;
  }).join('')}</div>`).join('');
  return `<div class="kb">${keyboard}</div><div class="nks">${named.map(([k, l]) => `<span><kbd>${esc(k)}</kbd>${l}</span>`).join('')}</div><p class="cap2">Hold Shift for the actions shown under keys.</p>`;
},
hints() {
  const c = st['hints.color'];
  const folder = '<svg viewBox="0 0 38 30"><path d="M2 6a3 3 0 0 1 3-3h9l3 3h16a3 3 0 0 1 3 3v16a3 3 0 0 1-3 3H5a3 3 0 0 1-3-3z" fill="#5ac8fa"/><path d="M2 11h34v14a3 3 0 0 1-3 3H5a3 3 0 0 1-3-3z" fill="#32ade6"/></svg>';
  return `<div class="mock" id="mock" style="--tc:${c};--tk:${ink(c)};--tf:${cssFont(st['hints.font'], st['hints.size'])}"><div class="mbar">Files</div><div class="mbody"><div class="mside">${['Home', 'Documents', 'Downloads', 'Music'].map(n => `<span class="t">${n}</span>`).join('')}</div><div class="mmain"><div class="mtool"><span class="t ib">‹</span><span class="t ib">›</span><span class="t ghost ib">⋯</span><span class="t f2">Search</span></div><div class="mgrid">${['Projects', 'Photos', 'Notes', 'Music', 'Archive', 'Shared'].map(n => `<span class="t fold">${folder}${n}</span>`).join('')}</div></div></div><div class="tags" id="tags"></div></div>`;
},
words() {
  return `<div class="doc" id="doc" style="--fc:${st['words.color']}"></div><div class="glass"><span class="dot" style="background:${st['words.color']}"></span><input id="tryFind" value="${esc(query)}" placeholder="Type to find" spellcheck="false" aria-label="Try find mode"><span class="k" id="findCount"></span></div><svg class="ptr" id="ptr" viewBox="0 0 16 22"><path d="M1 1v17l4.5-4.2 3 6.6 2.6-1.2-3-6.4H14z" fill="#fff" stroke="#000" stroke-width="1.2" stroke-linejoin="round"/></svg>`;
},
input() {
  // A 1920 px wide screen is 100cqw; the box sits 40 px in from its anchor.
  // Placed by layout, not a transform, so its text lands on whole pixels.
  const [h, v] = halves(st['input.position']), [ox, oy] = st['input.offset'], cq = px => px / 19.2 + 'cqw';
  const side = ['start', 'center', 'end'];
  const keys = ['Tab', st['keys.help']].filter(Boolean).map(k => `<kbd>${esc(k)}</kbd>`).join('');
  // The box as a launch opens it, in the mode `start` names.
  const [dot, hint] = st['input.start'] === 'hints' ? [st['hints.color'], 'Type a hint'] : [st['words.color'], 'Type to find'];
  const box = st['input.visible'] ? `<div class="ib2${st['input.translucent'] ? ' glassy' : ''}"><span class="dot" style="background:${dot}"></span>${hint}<span class="kc2">${keys}</span></div>` : '';
  return `<div class="scr"><div class="win" style="left:6%;top:8%;width:52%;height:58%"></div><div class="win" style="left:48%;top:30%;width:46%;height:56%;opacity:.85"></div><div class="ibl"><div class="ibw" style="justify-self:${side[h]};align-self:${side[v]};left:${cq(ox)};top:${cq(oy)}">${box || '<div class="hid">Hidden · your bar can still show it</div>'}</div></div></div>`;
},
advanced() {
  const every = st['scan.refresh_ms'];
  if (!every) return '<p class="cap2" style="margin:0">Wayhint scans when it starts and again after each action, never on a timer.</p>';
  const span = 10000, busyUntil = 3000, ticks = [];
  for (let t = 0, step = every; t <= span; t += step) { ticks.push(t); if (t >= busyUntil) step = Math.min(step * 2, 2000); }
  return `<div class="tl"><div class="active" style="width:${busyUntil / span * 100}%"></div><span class="lb" style="left:0">Changing</span><span class="lb" style="left:${busyUntil / span * 100}%">Idle</span><div class="ax"></div>${ticks.map(t => `<span class="tk" style="left:${t / span * 100}%"></span>`).join('')}${[0, 5, 10].map(s => `<b style="left:${s * 10}%">${s} s</b>`).join('')}</div><p class="cap2">${ticks.length} scans in 10 s. Every ${every} ms while the screen changes, doubling to 2 s once it settles.</p>`;
},
};

const SAMPLE = ['Documentation is easier to follow when the keyboard stays close. Read a paragraph, find the next link, and keep moving.', 'Open the documentation beside your editor. Search for a word, then choose the match you need.', 'Docs are useful even when you know the commands. They explain options and show examples.'];
function drawFind() {
  const doc = $('#doc');
  if (!doc) return;
  const q = query.toLowerCase(), from = st['words.match_start'], mark = st['words.first_character'];
  let n = 0;
  doc.innerHTML = SAMPLE.map(line => {
    if (!q) {
      if (mark === 'off') return `<p>${esc(line)}</p>`;
      const cls = {underline: 'fu', box: 'fb', dot: 'fd'}[mark];
      return `<p>${line.replace(/[\p{L}\p{N}]+/gu, w => `<span class="${cls}">${esc(w[0])}</span>${esc(w.slice(1))}`)}</p>`;
    }
    let out = '', at = 0;
    for (let i = line.toLowerCase().indexOf(q); i >= 0; i = line.toLowerCase().indexOf(q, i + 1)) {
      const before = line.slice(0, i);
      const starts = from === 'line' ? !before.trim() : from === 'sentence' ? !before.trim() || /[.!?]\s+$/.test(before) : !/[\p{L}\p{N}]$/u.test(before);
      if (!starts || i < at) continue;
      out += esc(line.slice(at, i)) + `<span class="m${n++ ? '' : ' cur'}">${esc(line.slice(i, i + q.length))}</span>`;
      at = i + q.length;
    }
    return `<p>${out + esc(line.slice(at))}</p>`;
  }).join('');
  $('#findCount').textContent = q && n && st['input.count'] ? `1 of ${n}` : '';
  const current = doc.querySelector('.m.cur'), pointer = $('#ptr');
  if (!current) { pointer.style.display = 'none'; return; }
  const box = $('#preview').getBoundingClientRect(), r = current.getBoundingClientRect();
  const along = {start: 0, center: .5, end: 1}[st['words.cursor']];
  pointer.style.display = '';
  pointer.style.left = r.left - box.left + r.width * along - 1 + 'px';
  pointer.style.top = r.top - box.top + r.height / 2 + 'px';
}
function drawTags() {
  const mock = $('#mock');
  if (!mock) return;
  const box = mock.getBoundingClientRect(), pos = st['hints.position'], [ox, oy] = st['hints.offset'];
  // In the mock, only the icon buttons and the search field have no text to find.
  const findable = e => !e.matches('.ib, .f2');
  const targets = [...mock.querySelectorAll('.t')].filter(e => e.offsetParent
    && !(st['hints.hide_hidden'] && e.classList.contains('ghost'))
    && !(st['hints.skip_findable'] && findable(e)));
  const letters = st['keys.alphabet'].toUpperCase() || '?', count = targets.length + (st['hints.window_hint'] ? 1 : 0);
  const label = i => count <= letters.length ? letters[i % letters.length] : letters[Math.floor(i / letters.length) % letters.length] + letters[i % letters.length];
  const tag = (x, y, tx, ty, i) => `<span class="tag" style="left:${x + ox}px;top:${y + oy}px;transform:translate(${tx}%,${ty}%)">${esc(label(i))}</span>`;
  let html = targets.map((e, i) => {
    const r = e.getBoundingClientRect(), x = r.left - box.left, y = r.top - box.top;
    if (pos === 'auto') return x > 22 ? tag(x - 3, y + r.height / 2, -100, -50, i) : tag(x + 2, y + r.height / 2, 0, -50, i);
    const [a, b] = halves(pos);
    return tag(x + r.width * a / 2, y + r.height * b / 2, -50, -50, i);
  }).join('');
  if (st['hints.window_hint']) {
    const bar = mock.querySelector('.mbar').getBoundingClientRect();
    html += tag(box.width - 24, bar.top - box.top + bar.height / 2, -50, -50, targets.length);
  }
  $('#tags').innerHTML = html;
}
const afterDraw = () => { drawTags(); drawFind(); };

/* ---------- accessibility ---------- */
const STATES = {reads: ['Readable', '#34c759'], reopen: ['Reopen', '#ff9f0a'], fix: ['Fix', '#ff453a'], pixels: ['Pixel Hints', '#8e8e93']};
// "org.telegram.desktop" reads as Telegram: the generic parts go.
const GENERIC = new Set(['org', 'com', 'io', 'net', 'dev', 'app', 'desktop', 'gtk', 'qt']);
const appName = cls => {
  if (/^steam_app_\d+$/i.test(cls)) return 'Steam game';
  cls = cls.replace(/\.exe$/i, '');
  const parts = cls.split('.').filter(p => p && !GENERIC.has(p.toLowerCase()));
  const n = parts.pop() || cls;
  return n[0].toUpperCase() + n.slice(1);
};
const ok = () => doctor && !doctor.error;
// The compositor won't share window pictures (Sway): no pixel tags.
const blindPixels = () => ok() && doctor.pixels === false;
const where = () => doctor.compositor || 'your compositor';
const stateName = st => st === 'pixels' && blindPixels() ? 'No Hints' : STATES[st][0];
const unread = () => ok() ? doctor.apps.filter(a => a.state === 'fix' || a.state === 'reopen') : [];
const missing = () => ok() ? doctor.settings.filter(s => !s.done) : [];
const issues = () => unread().length + missing().length;
const plural = (n, one, many = one + 's') => `${n} ${n === 1 ? one : many}`;
const names = apps => [...new Set(apps.map(a => appName(a.class)))].join(', ');
const WARN = '<svg class="warn" viewBox="0 0 20 18"><path d="M8.3 1.5a2 2 0 0 1 3.4 0l7.6 13.2a2 2 0 0 1-1.7 3H2.4a2 2 0 0 1-1.7-3z" fill="#ff9f0a"/><path d="M10 6v5" stroke="#fff" stroke-width="2" stroke-linecap="round"/><circle cx="10" cy="14.2" r="1.15" fill="#fff"/></svg>';

// What goes at the top of a pane that needs you: what's wrong, what
// it costs, and the one button that sorts it.
function callout() {
  const fix = doctor.apps.filter(a => a.state === 'fix'), reopen = doctor.apps.filter(a => a.state === 'reopen');
  const settings = missing();
  if (!settings.length && !reopen.length) return '';
  const title = fix.length ? `${plural(fix.length, 'open app')} can’t share controls with Wayhint`
    : settings.length ? 'Accessibility isn’t on for every app' : `Reopen ${names(reopen)}`;
  const verb = settings.length === 1 ? 'Fix' : 'Fix All';
  const text = settings.length
    ? `${blindPixels() ? 'Wayhint can’t put hints on their buttons or' : 'Wayhint guesses their buttons from pixels and can’t'} find their text. ${verb} adds the missing lines to your config files; then reopen the apps.`
    : `${reopen.length === 1 ? 'It' : 'They'} opened before ${reopen.length === 1 ? 'its' : 'their'} setup changed, so ${reopen.length === 1 ? 'it' : 'they'} can’t share controls until reopened.`;
  const button = settings.length ? `<button class="btn pri" data-fixall data-tip="Adds every missing line to your config files. Reopen the apps afterwards.">${verb}</button>` : '';
  return `<div class="callout">${WARN}<div><strong>${title}</strong><p>${text}</p></div>${button}</div>`;
}
const home = p => String(p).replace(/(?<![^\s"'(=:])\/home\/[^/\s]+/g, '~');

async function check() {
  checking = true;
  if (cur === 'a11y') render();
  try { doctor = await api('doctor'); } catch (e) { doctor = {error: String(e)}; }
  checking = false;
  if (['a11y', 'words', 'advanced', 'apps'].includes(cur)) render(); else nav();
  // The Add an App sheet may have opened before the apps were known.
  if ($('#openApps')) $('#openApps').innerHTML = openApps();
}
function a11yPane(s) {
  const again = `<div class="foot"><button class="btn" data-check ${checking ? 'disabled' : ''}>${checking ? '<span class="busy"></span> Checking' : 'Check Again'}</button></div>`;
  if (!doctor) return head(s) + '<div class="prev empty"><span class="busy"></span> Checking your open apps…</div>';
  if (doctor.error) return head(s) + `<div class="banner"><p>${esc(doctor.error)}</p></div>` + again;
  // One row per app and verdict: three kitty windows are one row.
  const apps = [];
  for (const a of doctor.apps) {
    const same = apps.find(b => b.class === a.class && b.state === a.state && b.fix === a.fix);
    if (same) same.count++; else apps.push({...a, count: 1});
  }
  const reads = doctor.apps.filter(a => a.state === 'reads').length;
  const summary = `<div class="prev"><div class="sum"><b>${reads}</b><p><strong>of ${doctor.apps.length} open apps share their controls</strong>Wayhint puts hints on their buttons and finds their text. ${blindPixels() ? `The others get no hints in ${esc(where())}.` : 'The others get hints from their pixels.'}</p></div><div class="chips">${apps.map(a => `<span class="chip" style="--c:${STATES[a.state][1]}"><i></i>${esc(appName(a.class))}${a.count > 1 ? ' ×' + a.count : ''}</span>`).join('')}</div></div>`;
  const verdict = (state, fix) => fix ? `<button class="btn pri" data-fix="${esc(fix)}" data-tip="Turns accessibility on for it. Reopen it afterwards.">Fix</button>` : `<span class="st ${state}">${stateName(state)}</span>`;
  const appRows = apps.map(a => `<div class="row"><div class="lab">${esc(appName(a.class))}${a.count > 1 ? ` <span style="color:var(--ink2)">×${a.count}</span>` : ''}<small>${esc(a.toolkit)} · ${esc(a.detail)}</small></div><div class="ctl">${verdict(a.state, a.fix)}</div></div>`);
  const settingRows = doctor.settings.map(t => `<div class="row"><div class="lab">${esc(t.title)}<small>${esc(t.need)}${t.done && t.file && !t.need.includes(t.file.split('/').pop()) ? ' · ' + esc(home(t.file)) : ''}</small></div><div class="ctl">${t.done ? '<span class="st reads">On</span>' : `<button class="btn pri" data-fix="${esc(t.id)}" data-tip="Adds ${esc(t.need)} for you.">Fix</button>`}</div></div>`);
  // The settings file's rows open it: the line they name is where to look.
  // A compositor that can't picture windows is in the summary already.
  const problems = doctor.checks.filter(c => c.mark !== 'ok' && !(blindPixels() && c.what === 'hyprland_toplevel_export_manager_v1')).map(c => {
    const fail = c.mark === 'fail';
    const open = c.what === 'settings file' ? '<button class="btn" data-edit>Open File</button>' : '';
    const what = c.what[0].toUpperCase() + c.what.slice(1);
    const detail = c.detail[0].toUpperCase() + c.detail.slice(1);
    return `<div class="row"><div class="lab">${esc(what)}<small>${esc(detail)}</small></div><div class="ctl"><span class="st ${fail ? 'bad' : 'reopen'}">${fail ? 'Error' : 'Warning'}</span>${open}</div></div>`;
  });
  return head(s) + callout() + summary
    + group('Open apps', appRows.length ? appRows : ['<div class="empty">No windows open</div>'])
    + group('Settings', settingRows, 'A fix adds lines to your config files. Apps already open keep their old setup until you reopen them.')
    + (problems.length ? group('Setup', problems) : '')
    + again;
}
async function runFix(id, button) {
  button.disabled = true;
  button.innerHTML = '<span class="busy"></span>';
  try { sheet('Fixed', await api('fix', {id})); } catch (e) { sheet('Couldn’t fix it', String(e)); }
  check();
}
async function fixAll(button) {
  button.disabled = true;
  button.innerHTML = '<span class="busy"></span> Fixing';
  const said = [];
  let failed = 0;
  for (const t of missing()) {
    try { said.push(await api('fix', {id: t.id})); } catch (e) { failed++; said.push(`${t.title}: ${e}`); }
  }
  sheet(failed ? `${plural(failed, 'fix', 'fixes')} didn’t apply` : 'Fixed', said.join('\n\n'));
  check();
}
// The sheet says what happened (`text`, shown as the file lines it is),
// or with `act` asks first: `message`, Cancel, and a button named
// `act.label` that runs `act.run`. Cancel is the default, as the risky
// choice never is.
let asked = null;
function sheet(title, text, act) {
  beforeSheet = focusMark() || beforeSheet;
  asked = act || null;
  $('#sheetTitle').textContent = title;
  $('#sheetText').textContent = act ? '' : home(text);
  $('#sheetText').hidden = !!act;
  $('#sheetMsg').textContent = act ? text : '';
  $('#sheetMsg').hidden = !act;
  $('#sheetBody').innerHTML = act?.body || '';
  $('#sheetBody').hidden = !act?.body;
  $('#sheetCancel').hidden = !act;
  $('#sheetDone').textContent = act ? act.label : 'Done';
  $('#sheetDone').className = act && !act.pri ? 'btn danger' : 'btn pri';
  $('#sheetDone').disabled = false;
  $('#sheet').classList.add('open');
  ((act?.focus && $('#sheet ' + act.focus)) || (act ? $('#sheetCancel') : $('#sheetDone'))).focus();
}
function restore(id) {
  const s = SECTIONS.find(x => x.id === id), rows = ROWS.filter(r => r.sec === s && changed(r.k));
  sheet(`Restore ${s.name} settings to their defaults?`, `${plural(rows.length, 'setting')} you changed will go back to how Wayhint comes.`, {
    label: 'Restore',
    run() { rows.forEach(r => { st[r.k] = clone(r.d); queue(r.k, true); }); render(); },
  });
}

/* ---------- keyboard focus ---------- */
// The pane is a column of stops (rows, previews, buttons); arrows move
// between stops, and within one along its controls.
const STOP = '.row, .prev, .callout, .foot, .banner';
const controls = el => [...el.querySelectorAll('button:not(:disabled), input, select')].filter(c => c.offsetParent);
const stops = () => [...$('#pane').querySelectorAll(STOP)].filter(s => controls(s).length);
function enter(stop) {
  if (!stop) return false;
  const c = controls(stop.querySelector('.ctl') || stop)[0] || controls(stop)[0];
  c.focus();
  c.scrollIntoView({block: 'nearest'});
  return true;
}
// What has focus in the pane, said so it can be found again after the pane
// is drawn anew: its id, else its data attributes, else its stop.
function focusMark() {
  const el = document.activeElement;
  if (!el || !$('#pane').contains(el)) return null;
  const data = [...el.attributes].filter(a => a.name.startsWith('data-')).map(a => `[${a.name}="${CSS.escape(a.value)}"]`).join('');
  return {sel: el.id ? '#' + CSS.escape(el.id) : data && el.localName + data, at: stops().indexOf(el.closest(STOP))};
}
function refocus(mark) {
  if (!mark) return;
  const el = mark.sel && $('#pane').querySelector(mark.sel);
  if (el && !el.disabled) el.focus({preventScroll: true}); else enter(stops()[mark.at]);
}
function go(id) {
  cur = id;
  try { history.replaceState(null, '', '#' + cur); localStorage.setItem('pane', cur); } catch {}
  search = '';
  $('#search').value = '';
  recording = null;
  render();
  $('.pane').scrollTop = 0;
  const p = $('#pane');
  p.classList.remove('enter');
  void p.offsetWidth;  // restart the fade
  p.classList.add('enter');
}
function closeWindow() {
  flush().finally(() => tauri ? tauri.window.getCurrentWindow().close() : window.close());
}

/* ---------- panes ---------- */
// Redraws patch the live tree to match the new markup instead of replacing
// it, so a control keeps its element and its transitions play: a switch
// slides, a segment glides. Children are matched by position.
function patch(el, html) {
  const next = document.createElement(el.localName);
  next.innerHTML = html;
  sync(el, next);
}
function sync(a, b) {
  const old = [...a.childNodes], now = [...b.childNodes];
  now.forEach((n, i) => {
    const o = old[i];
    if (!o) a.append(n);
    else if (o.nodeName !== n.nodeName) o.replaceWith(n);
    else if (n.nodeType !== 1) { if (o.nodeValue !== n.nodeValue) o.nodeValue = n.nodeValue; }
    else {
      for (const {name} of [...o.attributes]) if (!n.hasAttribute(name)) o.removeAttribute(name);
      for (const {name, value} of n.attributes) if (o.getAttribute(name) !== value) o.setAttribute(name, value);
      sync(o, n);
      // A typed value lives in the property; leave the field being typed in.
      if ('value' in o && o.value !== n.value && o !== document.activeElement) o.value = n.value;
    }
  });
  old.slice(now.length).forEach(n => n.remove());
}
// The sidebar is one Tab stop: the selected pane, or the first
// hit while searching. Arrows move inside it.
function nav() {
  const q = search.toLowerCase(), was = $('#nav').contains(document.activeElement) && document.activeElement.dataset.nav;
  patch($('#nav'), SECTIONS.map(s => {
    const n = s.id === 'a11y' ? issues() : 0;
    const hit = !q || ROWS.some(r => r.sec === s && matches(r, q));
    const badge = n ? `<span class="n alert">${n}</span>` : '';
    return `${s.gap ? '<div class="nav-gap"></div>' : ''}<button class="nav${s.id === cur && !q ? ' on' : ''}${hit ? '' : ' dim'}" data-nav="${s.id}" tabindex="-1"><span class="tile" style="--t:${s.tile}"><svg viewBox="0 0 16 16">${s.icon}</svg></span>${s.name}${badge}</button>`;
  }).join(''));
  const stop = $('#nav .on') || $('#nav .nav:not(.dim)');
  if (stop) stop.tabIndex = 0;
  if (was) $(`#nav [data-nav="${was}"]`).focus({preventScroll: true});
}
function render() {
  const back = focusMark();
  const s = SECTIONS.find(x => x.id === cur);
  let html;
  if (search) {
    const q = search.toLowerCase();
    const hits = SECTIONS.map(x => [x, ROWS.filter(r => r.sec === x && matches(r, q))]).filter(([, r]) => r.length);
    html = `<div class="head"><div><h1>Results</h1><p>${hits.length ? 'Settings matching “' + esc(search) + '”' : 'No settings match “' + esc(search) + '”'}</p></div></div>` + hits.map(([x, r]) => group(x.name, r.map(row))).join('');
  } else if (s.id === 'a11y') {
    html = a11yPane(s);
  } else {
    // Find mode reads text through accessibility: say where it's missing.
    const blind = s.id === 'words' ? unread() : [];
    let notice = blind.length ? `<div class="callout">${WARN}<div><p>Find mode can’t read ${names(blind)} yet.</p></div><button class="btn" data-go="a11y">Accessibility…</button></div>` : '';
    // Pixel tags need window pictures, which only Hyprland shares.
    if (s.id === 'advanced' && blindPixels()) notice = `<div class="callout">${WARN}<div><strong>Pixel hints aren’t available in ${esc(where())}</strong><p>${esc(where())} doesn’t let Wayhint see inside windows, so apps that hide their controls get no hints. Pixel detection applies when you use Hyprland.</p></div><button class="btn" data-go="a11y">Accessibility…</button></div>`;
    html = head(s) + notice + (PREVIEW[s.id] ? `<div class="prev" id="preview">${PREVIEW[s.id]()}</div>` : '')
      + s.groups.map(g => group(g.title, g.rows.map(row), g.note)).join('')
      + `<div class="foot"><button class="btn" data-restore="${s.id}"${ROWS.some(r => r.sec === s && changed(r.k)) ? '' : ' disabled'}>Restore Defaults</button></div>`;
  }
  const banner = loadError ? `<div class="banner"><p>Wayhint’s config file doesn’t parse, so nothing here can be saved: ${esc(loadError)}</p><button class="btn" data-edit>Edit File…</button></div>` : '';
  patch($('#pane'), banner + html);
  $('#pane').classList.toggle('locked', !!loadError);
  nav();
  afterDraw();
  refocus(back);
}
function redrawPreview() {
  const box = $('#preview'), s = SECTIONS.find(x => x.id === cur);
  if (box && !search && PREVIEW[s.id]) { patch(box, PREVIEW[s.id]()); afterDraw(); }
  nav();
}
function set(k, v, soon = true) {
  st[k] = v;
  queue(k, soon);
  render();
}

/* ---------- events ---------- */
const pane = $('#pane');
pane.addEventListener('click', e => {
  const b = e.target.closest('button');
  if (!b) return;
  const d = b.dataset;
  if (d.set) set(d.set, JSON.parse(d.val));
  else if (d.reset) set(d.reset, clone(ROW[d.reset].d));
  else if (d.step) { const r = ROW[d.step]; set(d.step, Math.min(r.max, Math.max(r.min, st[d.step] + Number(d.d)))); }
  else if (d.rec) { recording = recording === d.rec ? null : d.rec; render(); }
  else if (d.untoken) { st['pixels.terminal_processes'].splice(Number(d.untoken), 1); set('pixels.terminal_processes', st['pixels.terminal_processes']); }
  else if (d.pick) { picked = Number(d.pick); render(); $(`[data-pick="${picked}"]`).focus(); }
  else if ('add' in d) addApp();
  else if ('unpick' in d) unexclude(picked);
  else if (d.restore) restore(d.restore);
  else if (d.fix) runFix(d.fix, b);
  else if ('fixall' in d) fixAll(b);
  else if (d.go) { go(d.go); enter(stops()[0]); }
  else if ('check' in d) check();
  else if ('edit' in d) api('edit_file');
});
pane.addEventListener('input', e => {
  const el = e.target;
  if (el.id === 'tryFind') {
    const before = query;
    query = el.value;
    drawFind();
    // Take back a character that left no match, as wayhint does.
    if (st['words.drop_no_match'] && query.length > before.length && !$('#doc .m')) { query = el.value = before; drawFind(); }
    return;
  }
  const k = el.dataset.in;
  if (!k) return;
  const r = ROW[k];
  if (r.t === 'range') {
    let v = Number(el.value);
    if (k === 'scan.refresh_ms' && v > 0 && v < 100) v = 100;  // wayhint's floor
    st[k] = v;
    el.style.setProperty('--p', percent(r));
    $('#' + el.id + '-o').textContent = shown(r);
  } else if (r.t === 'offset') {
    const v = [...st[k]];
    v[Number(el.dataset.i)] = Math.max(-500, Math.min(500, parseInt(el.value, 10) || 0));
    st[k] = v;
  } else if (r.t === 'color') st[k] = el.value + st[k].slice(7);
  else st[k] = el.value;
  if (r.scale) el.parentElement.style.setProperty('--n', el.value.length);
  if (r.t === 'text') {
    const lab = el.closest('.row').querySelector('.lab');
    lab.querySelector('small')?.remove();
    lab.insertAdjacentHTML('beforeend', sub(r));
  }
  queue(k, r.t === 'sel');
  redrawPreview();
});
pane.addEventListener('change', e => { if (e.target.dataset.in) render(); });
pane.addEventListener('keydown', e => {
  const el = e.target;
  if ('pick' in el.dataset) {
    const i = Number(el.dataset.pick), n = st['exclude.apps'].length;
    if (e.key === 'Delete' || e.key === 'Backspace') { e.preventDefault(); e.stopPropagation(); unexclude(i); return; }
    const to = {ArrowUp: i - 1, ArrowDown: i + 1, Home: 0, End: n - 1}[e.key];
    if (to !== undefined && to >= 0 && to < n) {
      e.preventDefault();
      e.stopPropagation();
      picked = to;
      render();
      $(`[data-pick="${to}"]`).focus();
    }
    return;
  }
  if (!('token' in el.dataset) || e.key !== 'Enter') return;
  const v = el.value.trim(), list = st['pixels.terminal_processes'];
  if (v && !list.includes(v)) set('pixels.terminal_processes', [...list, v]);
  $('#pixels-terminal_processes')?.focus();
});
addEventListener('keydown', e => {
  if (recording) {
    if (['Shift', 'Control', 'Alt', 'Meta', 'CapsLock'].includes(e.key)) return;
    // The key is the new shortcut: it neither navigates nor closes.
    e.preventDefault();
    e.stopPropagation();
    const k = recording;
    recording = null;
    if (e.key === 'Escape' && k !== 'keys.close') { render(); return; }
    if ((e.key === 'Backspace' || e.key === 'Delete') && ROW[k].nullable) { set(k, false); return; }
    set(k, {' ': 'Space', Escape: 'Esc', ArrowUp: 'Up', ArrowDown: 'Down', ArrowLeft: 'Left', ArrowRight: 'Right'}[e.key] || e.key);
    return;
  }
  if (e.ctrlKey && (e.key === 'w' || e.key === 'q')) { e.preventDefault(); closeWindow(); }
  else if (e.ctrlKey && e.key === 'f') { e.preventDefault(); $('#search').focus(); }
  else if (e.key === 'Escape' && $('#sheet').classList.contains('open')) { e.preventDefault(); e.stopPropagation(); closeSheet(); }
}, true);
// Arrows: up and down through the sidebar or the pane's rows, left and
// right between them and along a row. Esc clears a search, else closes.
const TYPED = /^(text|search|number|range|)$/;
addEventListener('keydown', e => {
  if (recording || e.ctrlKey || e.altKey || e.metaKey || $('#sheet').classList.contains('open')) return;
  const el = document.activeElement, key = e.key;
  if (key === 'Escape') {
    e.preventDefault();
    if (search) { search = $('#search').value = ''; render(); } else closeWindow();
    return;
  }
  if (!/^(Arrow(Up|Down|Left|Right)|Home|End)$/.test(key)) return;
  const typed = el.localName === 'input' && TYPED.test(el.type);
  const sidebar = $('#nav').contains(el) || el === document.body;
  if ($('#look').contains(el)) {
    const opts = [...$('#look').children], i = opts.indexOf(el);
    const next = {ArrowLeft: opts[i - 1], ArrowRight: opts[i + 1]}[key];
    e.preventDefault();
    if (next) next.click();
    else if (key === 'ArrowUp') [...$('#nav').querySelectorAll('.nav:not(.dim)')].pop().focus();
  } else if (el.id === 'search') {
    if (key !== 'ArrowDown') return;
    e.preventDefault();
    search ? enter(stops()[0]) : $('#nav .on')?.focus();
  } else if (sidebar) {
    const items = [...$('#nav').querySelectorAll('.nav:not(.dim)')], i = items.indexOf(el);
    const to = {ArrowUp: i - 1, ArrowDown: i < 0 ? 0 : i + 1, Home: 0, End: items.length - 1}[key];
    e.preventDefault();
    if (key === 'ArrowRight') enter(stops()[0]);
    else if (key === 'ArrowUp' && i === 0) $('#search').focus();
    else if (items[to]) {
      if (!search) go(items[to].dataset.nav);
      $(`#nav [data-nav="${items[to].dataset.nav}"]`).focus();
    } else if (key === 'ArrowDown') $('#look [aria-checked=true]').focus();
  } else if ($('#pane').contains(el)) {
    const stop = el.closest(STOP);
    if (key === 'ArrowUp' || key === 'ArrowDown') {
      const all = stops(), i = all.indexOf(stop);
      e.preventDefault();
      enter(all[i + (key === 'ArrowDown' ? 1 : -1)]);
    } else if ((key === 'ArrowLeft' || key === 'ArrowRight') && !typed) {
      const row = controls(stop), i = row.indexOf(el), next = row[i + (key === 'ArrowRight' ? 1 : -1)];
      e.preventDefault();
      if (next) next.focus();
      else if (key === 'ArrowLeft') ($('#nav .on') || $('#nav [tabindex="0"]') || $('#search')).focus();
    }
  }
});
addEventListener('click', e => { if (recording && !e.target.closest('[data-rec]')) { recording = null; render(); } });
$('#nav').addEventListener('click', e => {
  const b = e.target.closest('[data-nav]');
  if (b) { go(b.dataset.nav); $('#nav .on').focus(); }
});
$('#search').addEventListener('input', e => { search = e.target.value.trim(); render(); });
$('#editFile').onclick = () => api('edit_file');

// Appearance: System follows the desktop; Light and Dark pin this window.
// theme.js applies the saved choice before the page draws.
function look(theme) {
  const opts = [...$('#look').children];
  $('#look').style.cssText = thumb(opts.findIndex(b => b.dataset.theme === theme), opts.length);
  for (const b of opts) {
    const on = b.dataset.theme === theme;
    b.setAttribute('aria-checked', on);
    b.tabIndex = on ? 0 : -1;
  }
  if (theme === 'system') delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = theme;
  try { localStorage.setItem('theme', theme); } catch {}
  afterDraw();
}
look(document.documentElement.dataset.theme || 'system');
$('#look').addEventListener('click', e => { const b = e.target.closest('[data-theme]'); if (b) { look(b.dataset.theme); b.focus(); } });
// Focus goes back where it was before the sheet, or as near as is left.
let beforeSheet = null;
function closeSheet(confirmed) {
  const act = asked;
  asked = null;
  $('#sheet').classList.remove('open');
  if (confirmed && act) act.run();
  refocus(beforeSheet);
}
$('#sheetDone').onclick = () => closeSheet(true);
$('#sheetCancel').onclick = () => closeSheet(false);
$('#sheet').addEventListener('click', e => {
  if (e.target.id === 'sheet') closeSheet(false);
  const take = e.target.closest('[data-take]');
  if (take) { closeSheet(false); exclude(take.dataset.take); }
});
$('#sheetBody').addEventListener('input', e => { if (e.target.id === 'addName') $('#sheetDone').disabled = !e.target.value.trim() || e.target.value.includes('/'); });
$('#sheetBody').addEventListener('keydown', e => {
  if (e.target.id === 'addName' && e.key === 'Enter' && !$('#sheetDone').disabled) { e.preventDefault(); closeSheet(true); }
  // Up and down move through the open apps, and into the field after them.
  if (!/^Arrow(Up|Down)$/.test(e.key)) return;
  const all = [...$('#sheetBody').querySelectorAll('.it:not(:disabled), #addName')], i = all.indexOf(e.target);
  const next = all[i + (e.key === 'ArrowDown' ? 1 : -1)];
  if (i >= 0 && next) { e.preventDefault(); next.focus(); }
});

// Tooltips: hover rests on a control for a moment, and a small label says
// what it does, under it or over it where there's no room.
// Moving away, scrolling, typing or clicking puts it away.
const tip = document.createElement('div');
tip.className = 'tip';
tip.setAttribute('role', 'tooltip');
document.body.append(tip);
let tipFor = null, tipTimer;
function hideTip() {
  clearTimeout(tipTimer);
  tipFor = null;
  tip.classList.remove('on');
}
function showTip(el) {
  tip.textContent = el.dataset.tip;
  tip.classList.add('on');
  const r = el.getBoundingClientRect(), t = tip.getBoundingClientRect();
  const below = r.bottom + 8 + t.height < innerHeight;
  tip.style.left = Math.max(8, Math.min(innerWidth - t.width - 8, r.left + r.width / 2 - t.width / 2)) + 'px';
  tip.style.top = (below ? r.bottom + 8 : r.top - 8 - t.height) + 'px';
}
addEventListener('pointerover', e => {
  const el = e.target.closest?.('[data-tip]');
  if (el === tipFor) return;
  // Once one tooltip is up, the next shows at once.
  const quick = tip.classList.contains('on');
  hideTip();
  if (!el || recording) return;
  tipFor = el;
  tipTimer = setTimeout(() => showTip(el), quick ? 0 : 600);
});
for (const type of ['pointerdown', 'keydown', 'wheel']) addEventListener(type, hideTip, true);
$('.pane').addEventListener('scroll', hideTip);
document.documentElement.addEventListener('pointerleave', hideTip);
new ResizeObserver(afterDraw).observe(document.body);
document.fonts?.ready.then(afterDraw);

/* ---------- start ---------- */
async function start() {
  try {
    const loaded = await api('load');
    path = loaded.path;
    loadError = loaded.error;
    for (const r of ROWS) {
      if (r.k in loaded.defaults) r.d = loaded.defaults[r.k];
      st[r.k] = clone(r.k in loaded.values ? loaded.values[r.k] : r.d);
    }
  } catch (e) {
    loadError = String(e);
  }
  $('#path').textContent = home(path);
  status(tauri ? 'Changes save as you make them' : 'Sample data: nothing is saved');
  render();
  $('#nav .on')?.focus();
  check();
}

// Sample data for a plain browser, where the window's commands don't exist.
const DEMO = {
  load: () => ({path: '/home/you/.config/wayhint/config.toml', values: {'keys.peek': 'W', 'exclude.apps': ['gimp', 'org.inkscape.Inkscape']}, defaults: {}, error: null}),
  save: () => null,
  edit_file: () => null,
  fix: ({id}) => `Added to ~/.config/electron-flags.conf:\n--force-renderer-accessibility\nRestart the app to apply it. (${id}, sample)`,
  doctor: () => ({
    compositor: 'Hyprland',
    pixels: true,
    checks: [{mark: 'ok', what: 'accessibility bus', detail: '9 apps on it'}],
    settings: [
      {id: 'qt', title: 'Qt apps', need: "QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1 in Hyprland's environment", file: '/home/you/.config/hypr/configs/env.lua', done: true},
      {id: 'chromium-env', title: 'Chromium and Electron apps', need: "ACCESSIBILITY_ENABLED=1 in Hyprland's environment", file: '/home/you/.config/hypr/configs/env.lua', done: true},
      {id: 'electron-flag', title: 'Electron apps', need: '--force-renderer-accessibility in ~/.config/electron-flags.conf', file: null, done: false},
      {id: 'kitty', title: 'kitty', need: 'remote control in kitty.conf, which find mode reads kitty through', file: '/home/you/.config/kitty/kitty.conf', done: true},
    ],
    apps: [
      {pid: 1, class: 'firefox', toolkit: 'GTK', state: 'reads', detail: 'shares its controls', fix: null},
      {pid: 2, class: 'org.kde.dolphin', toolkit: 'Qt', state: 'reads', detail: 'shares its controls', fix: null},
      {pid: 3, class: 'kitty', toolkit: 'kitty', state: 'reads', detail: "text through kitty's remote control", fix: null},
      {pid: 4, class: 'kitty', toolkit: 'kitty', state: 'reads', detail: "text through kitty's remote control", fix: null},
      {pid: 5, class: 'code', toolkit: 'Electron', state: 'fix', detail: 'needs --force-renderer-accessibility', fix: 'electron-flag'},
      {pid: 6, class: 'org.telegram.desktop', toolkit: 'Qt', state: 'reopen', detail: 'opened before the accessibility bus restarted: reopen it', fix: null},
      {pid: 7, class: 'steam', toolkit: 'Other', state: 'pixels', detail: "doesn't share its controls: wayhint reads its pixels", fix: null},
      {pid: 8, class: 'steam_app_1245620', toolkit: 'Other', state: 'pixels', detail: "doesn't share its controls: wayhint reads its pixels", fix: null, game: true},
      {pid: 9, class: 'blender', toolkit: 'Other', state: 'pixels', detail: "doesn't share its controls: wayhint reads its pixels", fix: null},
    ],
  }),
};

start();
}
