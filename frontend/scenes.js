// Scènes : modèles, génération des points clés (calculée ici, sur le téléphone), bibliothèque,
// éditeur et aperçu. Le Pi ne reçoit qu'une définition compacte : quelques points clés par lampe.

import {
  css, hexToRgb, kelvinToRgb, kelvinToXy, keyframeRgb, mixKeyframes, rgbToHex, rgbToXy, xyToKelvin, xyToRgb,
} from './color.js';
import { call, loadScenes, state } from './state.js';
import {
  attempt, colorWheel, el, field, formatDuration, formatTime, icon, iconButton, openSheet, segmented, sheet, slider, toast,
} from './ui.js';

const SCHEMA = 1;
const FADE_MS = 800;
const MAX_PALETTE = 8;
const MAX_KEYFRAMES = 12;
const MIN_SEGMENT_MS = 1000;
const PREVIEW_MS = 6000;

/** Modèles proposés. Une entrée de palette est un blanc `{ k }` ou une couleur `{ c }`. */
export const TEMPLATES = [
  { name: 'Savane', mode: 'static', bri: 80, palette: [{ c: '#ffb347' }, { c: '#ff7f2a' }, { c: '#ffd27a' }, { c: '#e8603c' }] },
  {
    name: 'Coucher de soleil', mode: 'ramp', bri: 90, bri_end: 5, duration_min: 20, easing: 'smooth',
    palette: [{ k: 2700 }, { c: '#ff9a3c' }, { c: '#ff5e2b' }, { c: '#c8321f' }],
  },
  { name: 'Concentration', mode: 'static', bri: 100, palette: [{ k: 4000 }] },
  { name: 'Lecture', mode: 'static', bri: 90, palette: [{ k: 3000 }] },
  { name: 'Détente', mode: 'static', bri: 45, palette: [{ k: 2200 }, { c: '#ffb06a' }] },
  {
    name: 'Aurore boréale', mode: 'loop', bri: 70, duration_min: 2,
    palette: [{ c: '#3ef2a0' }, { c: '#2bb8ff' }, { c: '#8a5cff' }, { c: '#2de0c8' }],
  },
  { name: 'Veilleuse', mode: 'static', bri: 3, palette: [{ k: 2200 }] },
];

const WHITES = [[2200, 'Bougie'], [2700, 'Chaud'], [3000, 'Doux'], [3500, 'Neutre'], [4000, 'Frais'], [5000, 'Jour'], [6500, 'Froid']];

export const entryRgb = (e) => (e.k != null ? kelvinToRgb(e.k) : hexToRgb(e.c));
const entryXy = (e) => (e.k != null ? kelvinToXy(e.k) : rgbToXy(hexToRgb(e.c)));
const entryLabel = (e) => (e.k != null ? `blanc ${e.k} K` : `couleur ${e.c}`);

// ------------------------------------------------------------- génération

/** Valeur native pour une lampe : couleur, blanc ou rien, selon ses capacités. */
function nativeFor(entry, caps) {
  const range = caps.color_temperature;
  const clampK = (k) => {
    const v = Number.isFinite(k) ? Math.round(k / 10) * 10 : 2700;
    return Math.min(range.max_k, Math.max(range.min_k, v));
  };
  if (caps.color) {
    if (entry.k != null) return range ? { color_temperature_k: clampK(entry.k) } : { color: kelvinToXy(entry.k) };
    return { color: rgbToXy(hexToRgb(entry.c)) };
  }
  if (range) return { color_temperature_k: clampK(entry.k != null ? entry.k : xyToKelvin(entryXy(entry))) };
  return {};
}

const briFor = (caps, bri) => (caps.brightness ? Math.round(bri) : bri > 0 ? 100 : 0);

const EASINGS = {
  linear: (u) => u,
  smooth: (u) => (u < 0.5 ? 2 * u * u : 1 - (-2 * u + 2) ** 2 / 2),
};

/**
 * Simplifie une courbe échantillonnée (Ramer–Douglas–Peucker, écart mesuré à l'instant de
 * chaque point, comme une transition linéaire de l'ampoule). `pts` : [u, ...valeurs].
 */
function simplify(pts, eps) {
  const keep = new Array(pts.length).fill(false);
  keep[0] = keep[pts.length - 1] = true;
  const stack = [[0, pts.length - 1]];
  while (stack.length) {
    const [a, b] = stack.pop();
    let worst = 0;
    let index = -1;
    for (let i = a + 1; i < b; i++) {
      const f = (pts[i][0] - pts[a][0]) / (pts[b][0] - pts[a][0]);
      let d = 0;
      for (let k = 1; k < pts[i].length; k++) {
        d = Math.max(d, Math.abs(pts[i][k] - (pts[a][k] + (pts[b][k] - pts[a][k]) * f)));
      }
      if (d > worst) { worst = d; index = i; }
    }
    if (worst > eps) {
      keep[index] = true;
      stack.push([a, index], [index, b]);
    }
  }
  return pts.filter((_, i) => keep[i]);
}

/** Progression (coucher de soleil…) : courbe échantillonnée puis réduite à quelques points clés. */
function rampTrack(p, caps, D) {
  const n = p.palette.length;
  const ease = EASINGS[p.easing] || EASINGS.linear;
  const kelvinMode = !caps.color || (caps.color_temperature && p.palette.every((e) => e.k != null));
  const at = (q) => {
    const a = Math.min(n - 1, Math.floor(q));
    const b = Math.min(n - 1, a + 1);
    return [p.palette[a], p.palette[b], q - a];
  };
  const SAMPLES = 48;
  const pts = [];
  for (let s = 0; s <= SAMPLES; s++) {
    const u = s / SAMPLES;
    const progress = ease(u);
    const bri = p.bri + (p.bri_end - p.bri) * progress;
    const [ea, eb, f] = at(progress * (n - 1));
    if (kelvinMode) {
      const ka = nativeFor(ea, caps).color_temperature_k ?? 0;
      const kb = nativeFor(eb, caps).color_temperature_k ?? 0;
      pts.push([u, bri / 100, (ka + (kb - ka) * f) / 4500]);
    } else {
      const xa = entryXy(ea);
      const xb = entryXy(eb);
      pts.push([u, bri / 100, xa.x + (xb.x - xa.x) * f, xa.y + (xb.y - xa.y) * f]);
    }
  }
  let kept = pts;
  for (let eps = 0.008; eps < 1; eps *= 1.5) {
    kept = simplify(pts, eps);
    if (kept.length <= MAX_KEYFRAMES) break;
  }
  // Pas de segment de moins d'une seconde (aucun effet stroboscopique).
  const spaced = [kept[0]];
  for (const pt of kept.slice(1, -1)) {
    if ((pt[0] - spaced[spaced.length - 1][0]) * D >= MIN_SEGMENT_MS && (1 - pt[0]) * D >= MIN_SEGMENT_MS) spaced.push(pt);
  }
  spaced.push(kept[kept.length - 1]);
  return spaced.map(([u, b, ...v]) => {
    const frame = { t_ms: Math.round(u * D), brightness_pct: briFor(caps, b * 100) };
    if (kelvinMode) {
      const range = caps.color_temperature;
      if (range) frame.color_temperature_k = Math.min(range.max_k, Math.max(range.min_k, Math.round((v[0] * 4500) / 10) * 10));
    } else {
      frame.color = { x: Math.round(v[0] * 1e4) / 1e4, y: Math.round(v[1] * 1e4) / 1e4 };
    }
    return frame;
  });
}

function trackFor(p, caps, index, D) {
  const n = p.palette.length;
  const single = (entry) => [{ t_ms: 0, brightness_pct: briFor(caps, p.bri), ...nativeFor(entry, caps) }];
  if (!caps.brightness && !caps.color_temperature && !caps.color) return single(p.palette[0]);
  if (D === 0) return single(p.palette[index % n]);
  if (p.mode === 'loop') {
    // Chaque lampe parcourt la palette, décalée d'un cran : la pièce reste variée.
    return p.palette.map((_, j) => ({
      t_ms: Math.round((j * D) / n),
      brightness_pct: briFor(caps, p.bri),
      ...nativeFor(p.palette[(j + index) % n], caps),
    }));
  }
  return rampTrack(p, caps, D);
}

/** Définition compacte envoyée au Pi. */
export function buildScene(p) {
  const devices = p.devices.map((id) => state.devices.get(id)).filter(Boolean);
  const isStatic = p.mode === 'static' || (p.mode === 'loop' && p.palette.length === 1);
  const D = isStatic ? 0 : Math.round(p.duration_min * 60000);
  return {
    schema: SCHEMA,
    name: p.name.trim(),
    room_id: p.room_id ?? null,
    fade_ms: FADE_MS,
    duration_ms: D,
    loop: !isStatic && p.mode === 'loop',
    tracks: devices.map((d, i) => ({ device: d.id, keyframes: trackFor({ ...p, mode: isStatic ? 'static' : p.mode }, d.capabilities, i, D) })),
    editor: {
      v: 1, mode: p.mode, palette: p.palette, bri: p.bri, bri_end: p.bri_end, duration_min: p.duration_min, easing: p.easing,
    },
  };
}

/** Réglages d'éditeur d'une scène existante (ou déduits de ses points clés). */
function paramsFromScene(scene) {
  const base = {
    id: scene.id, name: scene.name, room_id: scene.room_id ?? null, devices: scene.tracks.map((t) => t.device),
    mode: scene.duration_ms === 0 ? 'static' : scene.loop ? 'loop' : 'ramp',
    bri: scene.tracks[0]?.keyframes[0]?.brightness_pct ?? 80, bri_end: 10, duration_min: Math.max(1, Math.round(scene.duration_ms / 60000)) || 10,
    easing: 'linear', palette: [],
  };
  const e = scene.editor;
  if (e && e.v === 1 && Array.isArray(e.palette) && e.palette.length) {
    return { ...base, mode: e.mode ?? base.mode, palette: e.palette, bri: e.bri ?? base.bri, bri_end: e.bri_end ?? base.bri_end, duration_min: e.duration_min ?? base.duration_min, easing: e.easing ?? 'linear' };
  }
  const seen = new Set();
  for (const t of scene.tracks) {
    const k = t.keyframes[0];
    const entry = k.color ? { c: rgbToHex(xyToRgb(k.color)) } : { k: k.color_temperature_k || 2700 };
    const key = JSON.stringify(entry);
    if (!seen.has(key)) { seen.add(key); base.palette.push(entry); }
  }
  if (!base.palette.length) base.palette.push({ k: 2700 });
  return base;
}

function paramsFromTemplate(template, roomId) {
  const room = state.rooms.find((r) => r.id === roomId);
  return {
    id: null,
    name: template.name,
    room_id: room ? room.id : null,
    devices: room ? [...room.devices] : [...state.devices.keys()],
    mode: template.mode,
    palette: template.palette.map((e) => ({ ...e })),
    bri: template.bri,
    bri_end: template.bri_end ?? 10,
    duration_min: template.duration_min ?? 10,
    easing: template.easing ?? 'linear',
  };
}

// ---------------------------------------------------------------- aperçu

/** État d'une piste à l'instant `t` (interpolation linéaire, comme les transitions natives). */
function frameAt(frames, t, D, loop) {
  if (frames.length === 1) return frames[0];
  for (let i = 0; i < frames.length - 1; i++) {
    if (t < frames[i + 1].t_ms) {
      return mixKeyframes(frames[i], frames[i + 1], (t - frames[i].t_ms) / (frames[i + 1].t_ms - frames[i].t_ms));
    }
  }
  const last = frames[frames.length - 1];
  if (loop && D > last.t_ms) return mixKeyframes(last, frames[0], (t - last.t_ms) / (D - last.t_ms));
  return last;
}

function trackGradient(track, D, loop) {
  if (D === 0) return css(keyframeRgb(track.keyframes[0]));
  const stops = [];
  for (let s = 0; s <= 32; s++) {
    const t = (s / 32) * D;
    stops.push(`${css(keyframeRgb(frameAt(track.keyframes, t, D, loop)))} ${(s / 32) * 100}%`);
  }
  return `linear-gradient(90deg, ${stops.join(', ')})`;
}

/** Couleurs représentatives d'une scène (tuile). */
export function sceneColors(scene) {
  const palette = scene.editor?.palette;
  if (Array.isArray(palette) && palette.length) return palette.slice(0, 4).map((e) => css(entryRgb(e)));
  return scene.tracks.slice(0, 4).map((t) => css(keyframeRgb({ ...t.keyframes[0], brightness_pct: 100 })));
}

export function gradientOf(colors) {
  if (colors.length === 1) return `linear-gradient(135deg, ${colors[0]}, ${colors[0]})`;
  return `linear-gradient(135deg, ${colors.join(', ')})`;
}

// --------------------------------------------------------------- tuiles

const isRunning = (scene) => state.runs.some((r) => r.source.kind === 'scene' && r.source.scene_id === scene.id);

function sceneMeta(scene) {
  if (scene.duration_ms === 0) return 'Statique';
  return `${scene.loop ? 'Boucle' : 'Progression'} · ${formatDuration(scene.duration_ms)}`;
}

export async function activateScene(scene) {
  await attempt(() => call(`/api/scenes/${scene.id}/activate`, { method: 'POST' }));
}

export function sceneTile(scene, { small = false } = {}) {
  const tile = el('div', { class: `scene-tile${small ? ' small' : ''}${isRunning(scene) ? ' running' : ''}`, dataset: { scene: scene.id } });
  tile.style.setProperty('--grad', gradientOf(sceneColors(scene)));
  const play = el('button', {
    type: 'button', class: 'scene-play', 'aria-label': `Activer ${scene.name}`,
    onclick: () => {
      tile.classList.remove('pulse');
      void tile.offsetWidth;
      tile.classList.add('pulse');
      activateScene(scene);
    },
  }, el('span', { class: 'scene-name' }, scene.name), small ? null : el('span', { class: 'scene-meta' }, sceneMeta(scene)));
  tile.append(play, iconButton('more', `Modifier ${scene.name}`, () => openSceneEditor({ scene }), 'scene-edit'));
  return tile;
}

function templateTile(template, roomId, small = false) {
  const tile = el('div', { class: `scene-tile template${small ? ' small' : ''}` });
  tile.style.setProperty('--grad', gradientOf(template.palette.slice(0, 4).map((e) => css(entryRgb(e)))));
  tile.append(el('button', {
    type: 'button', class: 'scene-play', 'aria-label': `Créer la scène ${template.name}`,
    onclick: () => openSceneEditor({ template, roomId }),
  }, el('span', { class: 'scene-name' }, template.name), small ? null : el('span', { class: 'scene-meta' }, 'Modèle')));
  return tile;
}

/** Arrête une exécution. Déjà terminée (deuxième appui, fin naturelle) : rien à signaler. */
async function stopRun(id) {
  try {
    await call(`/api/runs/${id}`, { method: 'DELETE' });
  } catch (e) {
    if (e.status !== 404) throw e;
  }
  state.runs = state.runs.filter((r) => r.id !== id);
  refreshRuns();
  return true;
}

/** Bandeau des exécutions en cours, avec arrêt. */
export function runsBanner() {
  const box = el('div', { class: 'runs', hidden: state.runs.length === 0 });
  const tz = state.status?.time_zone || undefined;
  for (const run of state.runs) {
    const kind = run.source.kind === 'alarm' ? 'Réveil' : run.source.kind === 'preview' ? 'Essai' : 'Scène';
    const until = run.loop ? 'en boucle' : run.ends_ms ? `jusqu'à ${formatTime(run.ends_ms, tz)}` : '';
    const stop = el('button', {
      type: 'button', class: 'btn small',
      onclick: async () => {
        stop.disabled = true;
        if (await attempt(() => stopRun(run.id)) === undefined) stop.disabled = false;
      },
    }, icon('stop'), 'Arrêter');
    box.append(el('div', { class: 'run' },
      el('span', { class: 'run-dot', 'aria-hidden': 'true' }),
      el('div', { class: 'run-text' }, el('strong', {}, run.name), el('span', {}, `${kind} · ${run.devices.length} lampe${run.devices.length > 1 ? 's' : ''} · ${until}`)),
      stop));
  }
  return box;
}

/**
 * Met à jour les bandeaux et les tuiles en cours sans reconstruire la vue : un curseur en train
 * d'être glissé (la commande manuelle libère la lampe d'une scène) n'est pas interrompu.
 */
export function refreshRuns() {
  for (const box of document.querySelectorAll('.runs')) box.replaceWith(runsBanner());
  for (const tile of document.querySelectorAll('.scene-tile[data-scene]')) {
    const scene = state.scenes.find((s) => String(s.id) === tile.dataset.scene);
    tile.classList.toggle('running', Boolean(scene && isRunning(scene)));
  }
}

/** Bande de scènes d'une pièce (accueil). */
export function roomSceneStrip(room) {
  const scenes = state.scenes.filter((s) => s.room_id === room.id);
  const strip = el('div', { class: 'scene-strip', role: 'list', 'aria-label': `Scènes de ${room.name}` });
  if (scenes.length) {
    for (const s of scenes) strip.append(sceneTile(s, { small: true }));
  } else {
    for (const t of TEMPLATES.slice(0, 3)) strip.append(templateTile(t, room.id, true));
  }
  strip.append(el('button', {
    type: 'button', class: 'scene-add', 'aria-label': `Nouvelle scène pour ${room.name}`,
    onclick: () => openSceneEditor({ template: { name: '', mode: 'static', bri: 80, palette: [{ k: 2700 }] }, roomId: room.id }),
  }, icon('plus')));
  return strip;
}

/** Onglet Scènes. */
export function renderScenesView(root) {
  root.replaceChildren(runsBanner());
  const groups = [...state.rooms.map((r) => [r.name, r.id]), ['Toute la maison', null]];
  let any = false;
  for (const [title, roomId] of groups) {
    const scenes = state.scenes.filter((s) => (s.room_id ?? null) === roomId);
    if (!scenes.length) continue;
    any = true;
    root.append(el('h2', { class: 'section-title' }, title), el('div', { class: 'scene-grid' }, scenes.map((s) => sceneTile(s))));
  }
  if (!any) root.append(el('p', { class: 'empty-hint' }, 'Aucune scène enregistrée. Partez d’un modèle ou créez la vôtre.'));
  root.append(
    el('button', { type: 'button', class: 'btn wide', onclick: () => openSceneEditor({ template: { name: '', mode: 'static', bri: 80, palette: [{ k: 2700 }] } }) }, icon('plus'), 'Nouvelle scène'),
    el('h2', { class: 'section-title' }, 'Modèles'),
    el('div', { class: 'scene-grid' }, TEMPLATES.map((t) => templateTile(t, null))),
  );
}

// ------------------------------------------------------------ sélecteur

/** Choix d'une entrée de palette : roue des couleurs ou blanc. */
function pickColor(entry, onDone, onRemove) {
  const s = sheet('pick-sheet');
  s.title.textContent = 'Couleur';
  let current = { ...entry };
  const swatch = el('span', { class: 'pick-preview', 'aria-hidden': 'true' });
  const paint = () => { swatch.style.background = css(entryRgb(current)); };
  const wheel = colorWheel((rgb) => { current = { c: rgbToHex(rgb) }; paint(); });
  if (current.c) wheel.set(hexToRgb(current.c));
  const whites = el('div', { class: 'chips' }, WHITES.map(([k, label]) => {
    const b = el('button', { type: 'button', class: 'chip white', onclick: () => { current = { k }; paint(); } }, label);
    b.style.setProperty('--chip', css(kelvinToRgb(k)));
    return b;
  }));
  paint();
  s.body.replaceChildren(el('div', { class: 'pick' }, wheel.node, swatch), el('h3', { class: 'sub' }, 'Blancs'), whites);
  s.foot.replaceChildren(
    onRemove ? el('button', { type: 'button', class: 'btn ghost', onclick: () => { s.dialog.close(); onRemove(); } }, icon('trash'), 'Retirer') : null,
    el('button', { type: 'button', class: 'btn primary', onclick: () => { s.dialog.close(); onDone(current); } }, icon('check'), 'OK'),
  );
  openSheet(s);
}

// --------------------------------------------------------------- éditeur

let animation = 0;

/** Éditeur de scène : `{ scene }` pour modifier, `{ template, roomId }` pour créer. */
export function openSceneEditor({ scene = null, template = null, roomId = null } = {}) {
  const p = scene ? paramsFromScene(scene) : paramsFromTemplate(template ?? TEMPLATES[0], roomId);
  const s = sheet('scene-sheet', { full: true });
  s.title.textContent = scene ? 'Modifier la scène' : 'Nouvelle scène';
  cancelAnimationFrame(animation);

  const name = el('input', { type: 'text', value: p.name, maxLength: 40, placeholder: 'Nom de la scène', oninput: () => { p.name = name.value; } });

  const roomSelect = el('select', {
    onchange: () => {
      p.room_id = roomSelect.value ? Number(roomSelect.value) : null;
      const room = state.rooms.find((r) => r.id === p.room_id);
      if (room) p.devices = [...room.devices];
      renderDevices();
      update();
    },
  }, el('option', { value: '' }, 'Aucune (toute la maison)'), state.rooms.map((r) => el('option', { value: String(r.id), selected: r.id === p.room_id }, r.name)));

  const deviceList = el('div', { class: 'checklist' });
  const renderDevices = () => {
    deviceList.replaceChildren(...[...state.devices.values()].map((d) => {
      const box = el('input', {
        type: 'checkbox', checked: p.devices.includes(d.id),
        onchange: () => {
          p.devices = box.checked ? [...p.devices, d.id] : p.devices.filter((x) => x !== d.id);
          update();
        },
      });
      const caps = d.capabilities.color ? 'couleur' : d.capabilities.color_temperature ? 'blanc' : 'variation';
      return el('label', { class: 'check' }, box, el('span', {}, d.name), el('small', {}, caps));
    }));
  };
  renderDevices();

  const palette = el('div', { class: 'palette', role: 'list' });
  const renderPalette = () => {
    palette.replaceChildren(...p.palette.map((entry, i) => {
      const sw = el('button', {
        type: 'button', class: 'swatch', 'aria-label': `Couleur ${i + 1} : ${entryLabel(entry)}`,
        onclick: () => pickColor(entry, (next) => { p.palette[i] = next; renderPalette(); update(); },
          p.palette.length > 1 ? () => { p.palette.splice(i, 1); renderPalette(); update(); } : null),
      });
      sw.style.background = css(entryRgb(entry));
      return sw;
    }));
    if (p.palette.length < MAX_PALETTE) {
      palette.append(el('button', {
        type: 'button', class: 'swatch add', 'aria-label': 'Ajouter une couleur',
        onclick: () => pickColor({ c: '#ff8a3d' }, (next) => { p.palette.push(next); renderPalette(); update(); }),
      }, icon('plus')));
    }
  };
  renderPalette();

  const bri = slider({ min: 1, max: 100, value: p.bri, label: 'Luminosité', format: (v) => `${v} %`, oninput: (v) => { p.bri = v; update(); } });
  const briEnd = slider({ min: 0, max: 100, value: p.bri_end, label: 'Luminosité finale', format: (v) => (v === 0 ? 'éteinte' : `${v} %`), oninput: (v) => { p.bri_end = v; update(); } });
  const duration = slider({
    min: 1, max: 60, value: p.duration_min, label: 'Durée', format: (v) => `${v} min`,
    oninput: (v) => { p.duration_min = v; update(); },
  });
  const easing = segmented([['linear', 'Régulière'], ['smooth', 'Douce']], p.easing, (v) => { p.easing = v; update(); }, 'Courbe');
  const easingRow = field('Courbe', easing);
  const mode = segmented([['static', 'Fixe'], ['loop', 'Boucle'], ['ramp', 'Progression']], p.mode, (v) => { p.mode = v; update(); }, 'Type de scène');

  const preview = el('div', { class: 'preview' });
  const previewNote = el('p', { class: 'hint' });
  const playButton = el('button', { type: 'button', class: 'btn small', onclick: () => play() }, icon('play'), 'Aperçu');

  let definition = buildScene(p);
  let rows = [];

  function renderPreview() {
    rows = definition.tracks.map((track) => {
      const d = state.devices.get(track.device);
      const lamp = el('span', { class: 'pv-lamp' });
      const head = el('span', { class: 'pv-head' });
      const bar = el('div', { class: 'pv-bar' }, head);
      bar.style.background = trackGradient(track, definition.duration_ms, definition.loop);
      lamp.style.background = css(keyframeRgb(track.keyframes[0]));
      return { track, lamp, head, row: el('div', { class: 'pv-row' }, lamp, el('span', { class: 'pv-name' }, d?.name ?? track.device), bar) };
    });
    preview.replaceChildren(...rows.map((r) => r.row));
    const frames = definition.tracks.reduce((n, t) => n + t.keyframes.length, 0);
    previewNote.textContent = definition.tracks.length
      ? `${frames} point${frames > 1 ? 's' : ''} clé${frames > 1 ? 's' : ''} envoyé${frames > 1 ? 's' : ''} au Pi${definition.duration_ms ? ` · aperçu accéléré : ${formatDuration(definition.duration_ms)} en 6 s` : ''}.`
      : 'Choisissez au moins une lampe.';
    playButton.hidden = definition.duration_ms === 0;
  }

  function play() {
    cancelAnimationFrame(animation);
    const D = definition.duration_ms;
    if (!D) return;
    const start = performance.now();
    const frame = (now) => {
      const u = Math.min(1, (now - start) / PREVIEW_MS);
      for (const r of rows) {
        r.head.style.left = `${u * 100}%`;
        r.lamp.style.background = css(keyframeRgb(frameAt(r.track.keyframes, u * D, D, definition.loop)));
      }
      if (u < 1 && s.dialog.open) animation = requestAnimationFrame(frame);
    };
    animation = requestAnimationFrame(frame);
  }

  function update() {
    const dynamic = p.mode !== 'static';
    duration.row.hidden = !dynamic;
    briEnd.row.hidden = p.mode !== 'ramp';
    easingRow.hidden = p.mode !== 'ramp';
    bri.row.querySelector('.field-label').firstChild.textContent = p.mode === 'ramp' ? 'Luminosité de départ' : 'Luminosité';
    definition = buildScene(p);
    renderPreview();
  }

  s.body.replaceChildren(
    field('Nom', name),
    field('Pièce', roomSelect),
    el('div', { class: 'field' }, el('span', { class: 'field-label' }, 'Lampes'), deviceList),
    el('div', { class: 'field' }, el('span', { class: 'field-label' }, 'Type'), mode),
    el('div', { class: 'field' }, el('span', { class: 'field-label' }, 'Palette'), palette),
    bri.row, briEnd.row, duration.row, easingRow,
    el('div', { class: 'field' }, el('span', { class: 'field-label' }, 'Aperçu', playButton), preview, previewNote),
  );

  const valid = () => {
    definition = buildScene(p);
    if (!p.name.trim()) { toast('Donnez un nom à la scène.'); name.focus(); return null; }
    if (!definition.tracks.length) { toast('Choisissez au moins une lampe.'); return null; }
    return definition;
  };
  // L'essai sur les lampes s'arrête avec l'éditeur : une boucle ne tourne pas sans fin derrière lui.
  // Le dernier essai lancé (promesse : l'éditeur peut se fermer avant la réponse du Pi).
  let trial = null;
  s.dialog.addEventListener('close', async () => {
    const run = await trial;
    if (run) attempt(() => stopRun(run.id));
  }, { once: true });
  const tryOn = el('button', {
    type: 'button', class: 'btn ghost',
    onclick: async () => {
      const def = valid();
      if (!def) return;
      trial = attempt(() => call('/api/scenes/preview', { method: 'POST', body: def }));
      if (await trial) toast('Essai en cours sur les lampes, jusqu’à la fermeture de l’éditeur.');
    },
  }, icon('play'), 'Essayer');
  const save = el('button', {
    type: 'button', class: 'btn primary',
    onclick: async () => {
      const def = valid();
      if (!def) return;
      const saved = await attempt(() => call(p.id ? `/api/scenes/${p.id}` : '/api/scenes', { method: p.id ? 'PUT' : 'POST', body: def }));
      if (saved) {
        s.dialog.close();
        await attempt(loadScenes);
        if (!p.id) await activateScene(saved);
      }
    },
  }, icon('check'), p.id ? 'Enregistrer' : 'Créer et activer');
  let armed = false;
  const remove = p.id ? el('button', {
    type: 'button', class: 'btn danger',
    onclick: async () => {
      if (!armed) {
        armed = true;
        remove.lastChild.textContent = 'Confirmer';
        setTimeout(() => { armed = false; remove.lastChild.textContent = 'Supprimer'; }, 3000);
        return;
      }
      if (await attempt(() => call(`/api/scenes/${p.id}`, { method: 'DELETE' })) !== undefined) {
        s.dialog.close();
        await attempt(loadScenes);
      }
    },
  }, icon('trash'), el('span', {}, 'Supprimer')) : null;
  if (remove) s.body.append(remove);
  s.foot.replaceChildren(tryOn, save);
  update();
  openSheet(s);
}
