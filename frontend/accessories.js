// Boutons sans fil et capteurs d'air : carte de l'accueil, feuilles de réglage, graphique.

import { call, loadAccessories, state } from './state.js';
import { attempt, el, field, formatTime, icon, iconButton, openSheet, segmented, sheet } from './ui.js';

// Repères de la brochure de l'OFSP sur l'aération des écoles.
const CO2_LEVELS = [
  [1000, 'ok', 'Air excellent'],
  [1400, 'ok', 'Air bon'],
  [2000, 'warn', 'Air suffisant, aérez'],
  [Infinity, 'bad', 'Air mauvais, aérez'],
];
const CO2_GOOD_MAX = 1400;

const METRICS = [
  { key: 'co2_ppm', label: 'CO₂', unit: 'ppm', digits: 0, floor: 400, span: 1200, limit: [CO2_GOOD_MAX, `Air bon jusqu’à ${CO2_GOOD_MAX.toLocaleString('fr-CH')} ppm`] },
  { key: 'temperature_c', label: 'Température', unit: '°C', digits: 1, span: 4 },
  { key: 'humidity_pct', label: 'Humidité', unit: '%', digits: 0, span: 20 },
  { key: 'pm25_ugm3', label: 'Particules PM2,5', unit: 'µg/m³', digits: 1, floor: 0, span: 10 },
];
const RANGES = [[24, '24 h'], [168, '7 jours'], [720, '30 jours']];
const PRESSES = [['short', 'Appui court'], ['double', 'Double appui'], ['long', 'Appui long']];

const zone = () => state.status?.time_zone || undefined;
const connected = (a) => a.availability === 'connected';

function level(ppm) {
  const [, tone, text] = CO2_LEVELS.find(([max]) => ppm < max);
  return { tone, text };
}

function format(metric, value) {
  if (value == null) return '–';
  return `${value.toLocaleString('fr-CH', { minimumFractionDigits: metric.digits, maximumFractionDigits: metric.digits })} ${metric.unit}`;
}

const sensors = () => [...state.accessories.values()].filter((a) => a.sensor);

/** Mesures en une ligne ; un capteur muet n'affiche pas une ancienne valeur comme si elle était actuelle. */
function readingsText(a, keys = METRICS.map((m) => m.key)) {
  if (!connected(a)) return 'Capteur déconnecté';
  const parts = METRICS.filter((m) => keys.includes(m.key) && a.readings[m.key] != null).map((m) => format(m, a.readings[m.key]));
  return parts.length ? parts.join(' · ') : 'En attente d’une mesure';
}

// ------------------------------------------------------------- accueil

/** Une carte par capteur, en haut de l'accueil. */
export function airCards() {
  return el('div', { class: 'air-list' }, sensors().map((a) => {
    const card = el('button', { type: 'button', class: 'air', dataset: { air: a.id }, onclick: () => openSensorSheet(a.id) });
    paintAirCard(card, a);
    return card;
  }));
}

function paintAirCard(card, a) {
  const co2 = connected(a) ? a.readings.co2_ppm : null;
  const state = co2 != null ? level(co2) : null;
  card.replaceChildren(...[
    icon('air', 'air-icon'),
    el('span', { class: 'air-text' },
      el('span', { class: 'air-name' }, a.name),
      state ? el('span', { class: 'air-level' }, el('span', { class: 'air-dot', dataset: { tone: state.tone }, 'aria-hidden': 'true' }), state.text) : null,
      el('span', { class: 'air-more' }, readingsText(a, ['temperature_c', 'humidity_pct']))),
    co2 != null ? el('span', { class: 'air-value' }, Math.round(co2).toLocaleString('fr-CH'), el('small', {}, 'ppm CO₂')) : null,
  ].filter(Boolean));
}

// ------------------------------------------------------------ réglages

function describe(a) {
  const parts = [];
  if (a.buttons) parts.push(`${a.buttons} bouton${a.buttons > 1 ? 's' : ''}`);
  if (a.sensor) parts.push(readingsText(a, ['co2_ppm', 'temperature_c']));
  if (a.battery_pct != null) parts.push(`pile ${a.battery_pct} %`);
  if (!a.sensor && !connected(a)) parts.push('déconnecté');
  return parts.join(' · ');
}

export function accessoryList() {
  if (!state.accessories.size) {
    return el('p', { class: 'hint' }, 'Aucun bouton ni capteur appairé. L’appairage se fait sur le Pi, comme pour une lampe.');
  }
  return el('div', { class: 'list' }, [...state.accessories.values()].map((a) => el('div', { class: 'list-row' },
    icon(a.buttons ? 'remote' : 'air'),
    el('div', {}, el('strong', {}, a.name), el('small', {}, describe(a))),
    iconButton('edit', `Régler ${a.name}`, () => (a.buttons ? openButtonSheet(a.id) : openSensorSheet(a.id))))));
}

const uriOf = (a) => `/api/accessories/${encodeURIComponent(a.id)}`;

/** Champ de nom, enregistré à la validation du champ. */
function nameField(a, s) {
  const input = el('input', {
    type: 'text', value: a.name, maxLength: 40,
    onchange: async () => {
      const saved = await attempt(() => call(uriOf(a), { method: 'PATCH', body: { name: input.value.trim() || null } }));
      if (!saved) return;
      input.value = saved.name;
      s.title.textContent = saved.name;
      await attempt(loadAccessories);
    },
  });
  return field('Nom', input);
}

// ------------------------------------------------------------- boutons

const actionKey = (a) => (a ? (a.kind === 'scene' ? `scene:${a.scene_id}` : `${a.kind}:${a.room_id ?? ''}`) : '');

function actionOf(key) {
  const [kind, id] = key.split(':');
  return kind === 'scene' ? { kind, scene_id: Number(id) } : { kind, room_id: id ? Number(id) : null };
}

function actionSelect(current, label) {
  const option = (value, text) => el('option', { value, selected: value === current }, text);
  // Le verbe est répété : une fois la liste refermée, le titre du groupe ne se voit plus.
  const places = (kind, verb) => [
    option(`${kind}:`, `${verb} tout`),
    ...state.rooms.map((r) => option(`${kind}:${r.id}`, `${verb} ${r.name}`)),
  ];
  const group = (title, options) => el('optgroup', { label: title }, options);
  return el('select', { 'aria-label': label },
    option('', 'Ne rien faire'),
    group('Éteindre', places('off', 'Éteindre')),
    group('Allumer', places('on', 'Allumer')),
    group('Basculer : éteindre si allumé, sinon allumer', places('toggle', 'Basculer')),
    state.scenes.length ? group('Lancer une scène', state.scenes.map((x) => option(`scene:${x.id}`, `Scène ${x.name}`))) : null);
}

let buttonSheetId = null;

function openButtonSheet(id) {
  const a = state.accessories.get(id);
  if (!a) return;
  buttonSheetId = id;
  const s = sheet('button-sheet', { full: true });
  s.title.textContent = a.name;
  const rows = [];
  const groups = [];
  for (let button = 1; button <= a.buttons; button++) {
    groups.push(el('h3', { class: 'sub' }, `Bouton ${button}`), el('div', { class: 'press-list' }, PRESSES.map(([press, label]) => {
      const bound = a.actions.find((x) => x.button === button && x.press === press)?.action;
      const select = actionSelect(actionKey(bound), `Bouton ${button}, ${label.toLowerCase()}`);
      rows.push({ button, press, select });
      return el('label', { class: 'press-row', dataset: { press: `${button}:${press}` } }, el('span', {}, label), select);
    })));
  }
  s.body.replaceChildren(
    el('p', { class: 'hint' }, describe(a)),
    el('p', { id: 'press-seen', class: 'notice', role: 'status' }, 'Appuyez sur la télécommande : la ligne correspondante s’éclaire ici.'),
    ...groups,
    el('p', { class: 'hint' }, 'Le Pi exécute l’action, même téléphone éteint. « Éteindre » arrête aussi une scène ou un réveil en cours sur ces lampes.'),
    nameField(a, s),
  );
  s.foot.replaceChildren(el('button', {
    type: 'button', class: 'btn primary',
    onclick: async () => {
      const actions = rows.filter((r) => r.select.value)
        .map((r) => ({ button: r.button, press: r.press, action: actionOf(r.select.value) }));
      if (await attempt(() => call(`${uriOf(a)}/actions`, { method: 'PUT', body: { actions } }))) {
        s.dialog.close();
        await attempt(loadAccessories);
      }
    },
  }, icon('check'), 'Enregistrer'));
  s.dialog.addEventListener('close', () => { buttonSheetId = null; }, { once: true });
  openSheet(s);
}

/** Appui reçu en direct : montre lequel des boutons vient de servir. */
export function showPress({ id, button, press }) {
  if (id !== buttonSheetId) return;
  const row = document.querySelector(`#button-sheet [data-press="${button}:${press}"]`);
  if (!row) return;
  document.getElementById('press-seen').textContent = `Reçu : bouton ${button}, ${PRESSES.find(([p]) => p === press)[1].toLowerCase()}.`;
  row.classList.add('seen');
  row.scrollIntoView({ block: 'nearest' });
  clearTimeout(row.timer);
  row.timer = setTimeout(() => row.classList.remove('seen'), 2500);
}

// ------------------------------------------------------------- capteur

let sensorSheet = null;

function openSensorSheet(id) {
  const a = state.accessories.get(id);
  if (!a) return;
  const s = sheet('sensor-sheet', { full: true });
  s.title.textContent = a.name;
  s.foot.replaceChildren();
  const tiles = el('div', { class: 'tiles', role: 'radiogroup', 'aria-label': 'Mesure affichée' });
  const note = el('p', { class: 'hint' });
  const plot = el('figure', { class: 'plot' });
  let metric = METRICS.find((m) => a.readings[m.key] != null) ?? METRICS[0];
  let hours = 24;
  let history = null;
  let loadedAt = 0;

  const paintTiles = () => {
    const now = state.accessories.get(id);
    if (!now) return;
    const shown = METRICS.filter((m) => now.readings[m.key] != null || m === metric);
    const focused = tiles.contains(document.activeElement);
    tiles.replaceChildren(...shown.map((m) => el('button', {
      type: 'button', class: 'tile', role: 'radio', 'aria-checked': String(m === metric), dataset: { metric: m.key },
      onclick: () => { metric = m; paintTiles(); paintPlot(); },
    }, el('span', {}, m.label), el('strong', {}, connected(now) ? format(m, now.readings[m.key]) : '–'))));
    if (focused) tiles.querySelector('[aria-checked="true"]')?.focus();
    const co2 = connected(now) ? now.readings.co2_ppm : null;
    note.textContent = !connected(now) ? 'Capteur déconnecté : vérifiez son alimentation.' : co2 != null ? `${level(co2).text}.` : '';
  };
  const paintPlot = () => { if (history) drawPlot(plot, history, metric, hours); };
  const load = async () => {
    const wanted = hours;
    plot.classList.add('loading');
    const loaded = await attempt(() => call(`${uriOf(a)}/history?hours=${wanted}`));
    if (wanted !== hours) return;
    plot.classList.remove('loading');
    if (loaded) { history = loaded; loadedAt = Date.now(); paintPlot(); }
  };

  s.body.replaceChildren(tiles, note,
    segmented(RANGES, hours, (v) => { hours = v; load(); }, 'Période'),
    plot,
    el('p', { class: 'hint' }, 'Une mesure est gardée toutes les 5 minutes, pendant 30 jours. Repères de CO₂ : brochure de l’OFSP sur l’aération des écoles.'),
    nameField(a, s));
  sensorSheet = {
    id,
    refresh() {
      paintTiles();
      if (Date.now() - loadedAt > 300_000) { loadedAt = Date.now(); load(); }
    },
  };
  s.dialog.addEventListener('close', () => { sensorSheet = null; }, { once: true });
  openSheet(s);
  paintTiles();
  load();
}

/** Nouvelle mesure ou disponibilité : repeint ce qui est affiché, sans reconstruire la page. */
export function accessoryChanged(a) {
  const card = document.querySelector(`[data-air="${CSS.escape(a.id)}"]`);
  if (card) paintAirCard(card, a);
  if (sensorSheet?.id === a.id) sensorSheet.refresh();
}

// ----------------------------------------------------------- graphique

const SVG = 'http://www.w3.org/2000/svg';

function svg(tag, attributes = {}, text) {
  const node = document.createElementNS(SVG, tag);
  for (const [k, v] of Object.entries(attributes)) node.setAttribute(k, v);
  if (text != null) node.textContent = text;
  return node;
}

/** Échelle verticale : bornes et graduations rondes. */
export function scale(values, { floor, span }) {
  const low = Math.min(...values);
  const high = Math.max(...values);
  let min = floor != null ? Math.min(floor, low) : low;
  const max = Math.max(high, min + span);
  if (floor == null) min = Math.min(low, (low + high - span) / 2);
  const raw = (max - min) / 4;
  const power = 10 ** Math.floor(Math.log10(raw));
  const step = [1, 2, 5, 10].map((k) => k * power).find((k) => k >= raw);
  const from = Math.floor(min / step + 1e-9) * step;
  const ticks = [];
  for (let i = 0; ticks.length < 2 || ticks.at(-1) < max - 1e-9; i++) ticks.push(Number((from + i * step).toFixed(6)));
  return { min: ticks[0], max: ticks.at(-1), ticks };
}

/** Points consécutifs regroupés ; un trou dans les mesures coupe la ligne au lieu d'être inventé. */
export function runsOf(points, bucketMs) {
  const runs = [];
  for (const p of points) {
    const last = runs.at(-1);
    if (last && p.at - last.at(-1).at <= bucketMs * 2.5) last.push(p);
    else runs.push([p]);
  }
  return runs;
}

/** Heures rondes (24 h) ou jours, dans le fuseau du Pi. */
function timeTicks(from, to, hours) {
  const hourOf = new Intl.DateTimeFormat('fr-CH', { hour: 'numeric', hourCycle: 'h23', timeZone: zone() });
  const label = hours <= 24 ? (t) => formatTime(t, zone())
    : (t) => new Intl.DateTimeFormat('fr-CH', hours <= 168 ? { weekday: 'short', timeZone: zone() } : { day: 'numeric', month: 'numeric', timeZone: zone() }).format(t);
  const every = hours <= 24 ? 6 : 24;
  const all = [];
  for (let t = Math.ceil(from / 3_600_000) * 3_600_000; t <= to; t += 3_600_000) {
    if (parseInt(hourOf.format(t), 10) % every === 0) all.push(t);
  }
  const keep = hours > 168 ? 5 : 1;
  return all.filter((_, i) => i % keep === 0).map((t) => [t, label(t)]);
}

function drawPlot(plot, history, metric, hours) {
  const points = history.points.filter((p) => p[metric.key] != null)
    // Milieu de l'intervalle moyenné, sans dépasser l'instant présent.
    .map((p) => ({ at: Math.min(p.at_ms + history.bucket_ms / 2, history.to_ms), value: p[metric.key] }));
  if (!points.length) {
    plot.replaceChildren(el('p', { class: 'empty-hint' }, 'Pas encore de mesure sur cette période.'));
    return;
  }
  const W = Math.max(280, plot.clientWidth);
  const H = 220;
  const box = { left: 44, right: W - 12, top: 28, bottom: H - 26 };
  const y = scale(points.map((p) => p.value), metric);
  const px = (t) => box.left + ((t - history.from_ms) / (history.to_ms - history.from_ms)) * (box.right - box.left);
  const py = (v) => box.bottom - ((v - y.min) / (y.max - y.min)) * (box.bottom - box.top);
  const near = new Intl.DateTimeFormat('fr-CH', { ...(hours > 24 && { weekday: 'short', day: 'numeric' }), hour: '2-digit', minute: '2-digit', timeZone: zone() });
  const when = new Intl.DateTimeFormat('fr-CH', { weekday: 'short', day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit', timeZone: zone() });

  const chart = svg('svg', { viewBox: `0 0 ${W} ${H}`, width: W, height: H, role: 'img', tabindex: 0, 'aria-label': `${metric.label} sur ${RANGES.find(([h]) => h === hours)[1]} : de ${format(metric, Math.min(...points.map((p) => p.value)))} à ${format(metric, Math.max(...points.map((p) => p.value)))}. Valeurs dans le tableau.` });
  chart.append(svg('text', { x: 0, y: 10, class: 'axis' }, metric.unit));
  for (const t of y.ticks) {
    chart.append(svg('line', { x1: box.left, x2: box.right, y1: py(t), y2: py(t), class: 'grid' }),
      svg('text', { x: box.left - 8, y: py(t) + 4, class: 'axis', 'text-anchor': 'end' }, t.toLocaleString('fr-CH')));
  }
  for (const [t, label] of timeTicks(history.from_ms, history.to_ms, hours)) {
    const x = px(t);
    if (x < box.left + 14 || x > box.right - 10) continue;
    chart.append(svg('text', { x, y: H - 6, class: 'axis', 'text-anchor': 'middle' }, label));
  }
  if (metric.limit && metric.limit[0] < y.max) {
    const at = py(metric.limit[0]);
    chart.append(svg('line', { x1: box.left, x2: box.right, y1: at, y2: at, class: 'limit' }),
      // Nom du repère au-dessus du graphique : sur la ligne, la courbe le traverserait.
      svg('text', { x: box.right, y: 10, class: 'axis limit-name', 'text-anchor': 'end' }, `- - ${metric.limit[1]}`));
  }
  for (const run of runsOf(points, history.bucket_ms)) {
    if (run.length === 1) chart.append(svg('circle', { cx: px(run[0].at), cy: py(run[0].value), r: 2, class: 'lone' }));
    else chart.append(svg('path', { d: `M${run.map((p) => `${px(p.at).toFixed(1)} ${py(p.value).toFixed(1)}`).join('L')}`, class: 'series' }));
  }

  // Repère mobile : au doigt, à la souris ou aux flèches du clavier.
  const cross = svg('line', { y1: box.top, y2: box.bottom, class: 'cross' });
  const mark = svg('circle', { r: 5, class: 'mark' });
  const value = el('strong');
  const time = el('span');
  const tip = el('div', { class: 'tip', hidden: true }, value, time);
  chart.append(cross, mark);
  let index = -1;
  const pick = (i) => {
    index = Math.min(points.length - 1, Math.max(0, i));
    const p = points[index];
    const x = px(p.at);
    for (const [k, v] of [['x1', x], ['x2', x]]) cross.setAttribute(k, v);
    mark.setAttribute('cx', x);
    mark.setAttribute('cy', py(p.value));
    value.textContent = format(metric, p.value);
    time.textContent = `${near.format(p.at)}${metric.limit ? ` · ${level(p.value).text.toLowerCase()}` : ''}`;
    tip.hidden = false;
    chart.classList.add('picking');
    tip.style.left = `${Math.min(W - tip.offsetWidth, Math.max(0, x - tip.offsetWidth / 2))}px`;
  };
  const leave = () => { index = -1; tip.hidden = true; chart.classList.remove('picking'); };
  chart.addEventListener('pointermove', (e) => {
    const box2 = chart.getBoundingClientRect();
    const x = ((e.clientX - box2.left) / box2.width) * W;
    let best = 0;
    points.forEach((p, i) => { if (Math.abs(px(p.at) - x) < Math.abs(px(points[best].at) - x)) best = i; });
    pick(best);
  });
  chart.addEventListener('pointerleave', leave);
  chart.addEventListener('focus', () => { if (index < 0) pick(points.length - 1); });
  chart.addEventListener('blur', leave);
  chart.addEventListener('keydown', (e) => {
    const move = { ArrowLeft: -1, ArrowRight: 1, Home: -points.length, End: points.length }[e.key];
    if (!move) return;
    e.preventDefault();
    pick(index + move);
  });

  const table = el('details', { class: 'values' }, el('summary', {}, 'Voir les valeurs'),
    el('div', { class: 'values-scroll' }, el('table', {},
      el('thead', {}, el('tr', {}, el('th', {}, 'Heure'), el('th', {}, `${metric.label} (${metric.unit})`))),
      el('tbody', {}, points.toReversed().map((p) => el('tr', {}, el('td', {}, when.format(p.at)), el('td', {}, p.value.toLocaleString('fr-CH', { maximumFractionDigits: metric.digits }))))))),
    metric.limit ? el('p', { class: 'hint' }, `${metric.limit[1]}.`) : null);
  plot.replaceChildren(el('div', { class: 'plot-box' }, chart, tip), table);
}
