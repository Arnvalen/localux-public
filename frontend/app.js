// Localux — point d'entrée : navigation, accueil par pièce, cartes de lampes, réglages, direct.

import { accessoryChanged, accessoryList, airCards, showPress } from './accessories.js';
import { renderAlarmsView } from './alarms.js';
import { createDeliveryNotes, createOutbox } from './commands.js';
import { css, hexToRgb, kelvinToRgb, lampRgb, luminance, xyToRgb } from './color.js';
import { refreshRuns, renderScenesView, roomSceneStrip, runsBanner } from './scenes.js';
import {
  call, emit, forgetToken, loadAccessories, loadAll, loadAlarms, loadCurfews, loadDevices, loadPresence, loadRooms, loadScenes, loadStatus,
  readEvents, roomOf, setAccessory, setDevice, state, subscribe,
} from './state.js';
import {
  attempt, colorWheel, el, field, icon, iconButton, openSheet, segmented, sheet, slider, switchInput, throttle, toast,
} from './ui.js';

const BADGES = { connected: 'Connecté', disconnected: 'Déconnecté', unavailable: 'Indisponible' };
const TITLES = { maison: 'Maison', scenes: 'Scènes', reveils: 'Horaires' };
const WHITE_PRESETS = [[2200, 'Bougie'], [2700, 'Chaud'], [3000, 'Doux'], [3500, 'Neutre'], [4000, 'Frais']];
const QUICK_COLORS = ['#ff3b30', '#ff8a3d', '#ffd23f', '#3ef2a0', '#2bb8ff', '#3d5afe', '#8a5cff', '#ff4fb4'];

const $ = (sel) => document.querySelector(sel);
const sleep = (ms) => new Promise((resolve) => { setTimeout(resolve, ms); });

// ------------------------------------------------------------ commandes

const outbox = createOutbox(paintSending);
const deliveryNotes = createDeliveryNotes(paintSending);

function paintSending() {
  for (const [id, card] of cards) {
    const device = state.devices.get(id);
    if (device) paintCard(card, device);
  }
}

/** Identifiant de la demande, et de celles qu'elle double : arrivées en retard, elles ne seront pas exécutées. */
const orderHeaders = ({ key, replaces }) => ({ 'Idempotency-Key': key, ...(replaces.length && { 'Replaces-Keys': replaces.slice(-64).join(',') }) });

/** Demande reprise par une plus récente, d'ici ou d'un autre téléphone : ce n'est pas une panne. */
const replaced = (e) => (e.code ?? e.error) === 'command_superseded';

function sendState(id, patch) {
  return outbox.send(`device:${id}`, patch, async (body, turn) => {
    try {
      const device = await call(`/api/devices/${encodeURIComponent(id)}/state`, { method: 'PUT', body, headers: orderHeaders(turn) });
      if (!turn.stale()) setDevice(device);
      return true;
    } catch (e) {
      if (turn.stale()) return false;
      if (!replaced(e)) toast(e.message);
      attempt(async () => setDevice(await call(`/api/devices/${encodeURIComponent(id)}`)));
      return false;
    }
  });
}

function sendRoom(roomId, patch) {
  return outbox.send(`room:${roomId}`, patch, async (body, turn) => {
    const result = await attempt(() => call(`/api/rooms/${roomId}/state`, { method: 'PUT', body, headers: orderHeaders(turn) })
      .catch((e) => { if (!turn.stale()) throw e; }));
    if (!result || turn.stale()) return false;
    result.updated.forEach(setDevice);
    const errors = result.errors.filter((e) => !replaced(e));
    if (errors.length) toast(errors.map((e) => `${state.devices.get(e.device)?.name ?? e.device} : ${e.message}`).join(' · '));
    return true;
  });
}

/** Envoie une extinction à chaque lampe connue : une indisponibilité sera signalée explicitement. */
async function allOff() {
  await Promise.all([...state.devices.keys()].map((id) => sendState(id, { on: false })));
}

/** Allume chaque lampe connue, dans son dernier réglage (raccourci de l'icône). Une indisponibilité est signalée. */
async function allOn() {
  await Promise.all([...state.devices.keys()].map((id) => sendState(id, { on: true })));
}

// ------------------------------------------------------------- cartes

/** @type {Map<string, HTMLElement & { ui: any }>} */
const cards = new Map();

function lampCard(id) {
  const name = el('span', { class: 'lamp-name' });
  const status = el('span', { class: 'lamp-status' });
  const badge = el('span', { class: 'badge' });
  const open = el('button', { type: 'button', class: 'lamp-open', onclick: () => openLampSheet(id) },
    icon('bulb', 'lamp-icon'), name, status, badge);
  const power = switchInput({ id: `${id}-power`, onchange: () => sendState(id, { on: power.checked }) });
  const sendBri = throttle((v) => sendState(id, { brightness_pct: v }), 150);
  const bri = el('input', {
    type: 'range', id: `${id}-brightness`, class: 'lamp-bri', min: 1, max: 100, step: 1,
    oninput: () => {
      card.style.setProperty('--pct', `${bri.value}%`);
      status.textContent = `${bri.value} %`;
      sendBri(Number(bri.value));
    },
  });
  const card = el('article', { class: 'lamp', dataset: { id } }, open, power, bri);
  card.ui = { name, status, badge, power, bri, open };
  return card;
}

function paintCard(card, d) {
  const { ui } = card;
  const connected = d.availability === 'connected';
  const on = d.state.on && connected;
  ui.name.textContent = d.name;
  ui.badge.textContent = BADGES[d.availability] ?? d.availability;
  ui.badge.dataset.state = d.availability;
  ui.open.setAttribute('aria-label', `Réglages de ${d.name}`);
  ui.power.checked = d.state.on;
  ui.power.disabled = !connected;
  ui.power.setAttribute('aria-label', `${d.name} : allumer ou éteindre`);
  ui.bri.hidden = !d.capabilities.brightness;
  ui.bri.disabled = !connected;
  ui.bri.setAttribute('aria-label', `Luminosité de ${d.name}`);
  if (d.state.brightness_pct != null && document.activeElement !== ui.bri) ui.bri.value = d.state.brightness_pct;
  const sending = outbox.has(`device:${d.id}`) || outbox.has(`room:${roomOf(d.id)?.id}`);
  const deliveryNote = deliveryNotes.of(d);
  ui.status.textContent = sending ? 'Envoi…' : deliveryNote ?? (!connected
    ? BADGES[d.availability]
    : d.state.on ? (d.capabilities.brightness ? `${d.state.brightness_pct ?? 100} %` : 'Allumée') : 'Éteinte');
  card.dataset.on = String(on);
  card.dataset.state = d.availability;
  const rgb = lampRgb(d.state);
  const level = 0.45 + 0.55 * ((d.state.brightness_pct ?? 100) / 100);
  const dim = rgb.map((c) => c * level);
  const mid = rgb.map((c, i) => (c + dim[i]) / 2);
  card.style.setProperty('--lamp', rgb.map(Math.round).join(' '));
  card.style.setProperty('--lamp-dim', dim.map(Math.round).join(' '));
  // Encre sombre ou blanche : celle qui contraste le plus avec la carte (seuil WCAG ≈ 0,19).
  card.style.setProperty('--ink', luminance(mid) > 0.19 ? '24 20 14' : '255 255 255');
  card.style.setProperty('--pct', `${ui.bri.value}%`);
}

function cardFor(d) {
  let card = cards.get(d.id);
  if (!card) {
    card = lampCard(d.id);
    cards.set(d.id, card);
  }
  paintCard(card, d);
  return card;
}

// ------------------------------------------------------------ pièces

/** @type {Map<number, any>} */
const roomHeads = new Map();

function roomSection(room) {
  const sub = el('p', { class: 'room-sub' });
  const toggle = switchInput({ 'aria-label': `${room.name} : tout allumer ou éteindre`, onchange: () => sendRoom(room.id, { on: toggle.checked }) });
  const sendBri = throttle((v) => sendRoom(room.id, { brightness_pct: v }), 200);
  const bri = el('input', {
    type: 'range', class: 'room-bri', min: 1, max: 100, 'aria-label': `Luminosité de ${room.name}`,
    oninput: () => { section.style.setProperty('--pct', `${bri.value}%`); sendBri(Number(bri.value)); },
  });
  const tint = iconButton('palette', `Teinte et couleur de ${room.name}`, () => openRoomSheet(room.id), 'icon-btn room-tint');
  const grid = el('div', { class: 'lamp-grid' });
  const section = el('section', { class: 'room', dataset: { room: room.id } },
    el('header', { class: 'room-head' }, el('div', {}, el('h2', {}, room.name), sub), tint, toggle),
    bri, roomSceneStrip(room), grid);
  roomHeads.set(room.id, { room, sub, toggle, tint, bri, section });
  for (const id of room.devices) {
    const d = state.devices.get(id);
    if (d) grid.append(cardFor(d));
  }
  return section;
}

function updateRoomHeads() {
  for (const { room, sub, toggle, tint, bri, section } of roomHeads.values()) {
    const devices = room.devices.map((id) => state.devices.get(id)).filter(Boolean);
    const lit = devices.filter(isLit);
    sub.textContent = !devices.length
      ? 'Aucune lampe'
      : lit.length ? `${lit.length} allumée${lit.length > 1 ? 's' : ''} sur ${devices.length}` : 'Tout est éteint';
    toggle.checked = lit.length > 0;
    toggle.disabled = !devices.some((d) => d.availability === 'connected');
    tint.hidden = !devices.some((d) => d.capabilities.color || d.capabilities.color_temperature);
    const dimmable = devices.filter((d) => d.capabilities.brightness);
    bri.hidden = !dimmable.length;
    if (document.activeElement !== bri && lit.length) {
      bri.value = Math.round(lit.reduce((n, d) => n + (d.state.brightness_pct ?? 100), 0) / lit.length);
    }
    section.style.setProperty('--pct', `${bri.value}%`);
    section.dataset.lit = String(lit.length > 0);
    section.style.setProperty('--room-glow', litGradient(lit));
  }
  const anyOn = [...state.devices.values()].some(isLit);
  const quick = $('#all-off');
  if (quick) quick.hidden = !anyOn;
}

function renderHome() {
  const root = $('#view-maison');
  roomHeads.clear();
  const parts = [
    el('div', { class: 'quick' },
      el('button', { type: 'button', id: 'all-off', class: 'btn small', onclick: allOff, hidden: true }, icon('power'), 'Tout éteindre')),
    runsBanner(),
    airCards(),
  ];
  for (const room of state.rooms) parts.push(roomSection(room));
  const others = [...state.devices.values()].filter((d) => !roomOf(d.id));
  if (others.length) {
    parts.push(el('section', { class: 'room plain' },
      el('header', { class: 'room-head' }, el('h2', {}, state.rooms.length ? 'Autres lampes' : 'Lampes')),
      state.rooms.length ? null : el('p', { class: 'hint' }, 'Regroupez vos lampes par pièce dans Réglages pour les commander ensemble.'),
      el('div', { class: 'lamp-grid' }, others.map(cardFor))));
  }
  parts.push(el('p', { id: 'empty', class: 'empty-hint', hidden: state.devices.size > 0 }, 'Aucun appareil.'));
  for (const id of cards.keys()) if (!state.devices.has(id)) cards.delete(id);
  root.replaceChildren(...parts);
  updateRoomHeads();
}

// -------------------------------------------- réglage d'une lampe ou d'une pièce

let lightSheet = null;

function openLampSheet(id) {
  const d = state.devices.get(id);
  if (!d) return;
  openLightSheet({
    title: () => state.devices.get(id)?.name ?? d.name,
    detail: kindLabel(d),
    devices: () => [state.devices.get(id)].filter(Boolean),
    send: (patch) => sendState(id, patch),
  });
}

/** Mêmes réglages pour toute la pièce : chaque lampe prend ce qu'elle sait faire (côté service). */
function openRoomSheet(roomId) {
  const room = () => state.rooms.find((r) => r.id === roomId);
  const devices = () => (room()?.devices ?? []).map((id) => state.devices.get(id)).filter(Boolean);
  const n = devices().length;
  openLightSheet({
    title: () => room()?.name ?? 'Pièce',
    detail: `${n} lampe${n > 1 ? 's' : ''} réglée${n > 1 ? 's' : ''} ensemble`,
    devices,
    send: (patch) => sendRoom(roomId, patch),
  });
}

/** Plage de blancs couverte par au moins une lampe ; chacune s'arrête à ses propres limites. */
function whiteRange(devices) {
  const ranges = devices.map((d) => d.capabilities.color_temperature).filter(Boolean);
  if (!ranges.length) return null;
  return { min_k: Math.min(...ranges.map((r) => r.min_k)), max_k: Math.max(...ranges.map((r) => r.max_k)) };
}

const isLit = (d) => d.state.on && d.availability === 'connected';
const mean = (values) => (values.length ? Math.round(values.reduce((a, b) => a + b, 0) / values.length) : null);

/** Dégradé des couleurs allumées ; une seule couleur donne un aplat. */
function litGradient(lit) {
  const colors = lit.map((d) => css(lampRgb(d.state)));
  return colors.length ? `linear-gradient(90deg, ${[...colors, colors.at(-1)].join(', ')})` : 'none';
}

function openLightSheet(target) {
  const devices = target.devices();
  if (!devices.length) return;
  const { send } = target;
  const s = sheet('lamp-sheet');
  const glow = el('span', { class: 'hero-glow', 'aria-hidden': 'true' });
  const statusText = el('span', { class: 'hero-status' });
  const power = switchInput({ 'aria-label': 'Allumer ou éteindre', onchange: () => send({ on: power.checked }) });
  const sendBri = throttle((v) => send({ brightness_pct: v }), 150);
  const bri = slider({ min: 1, max: 100, value: 100, label: 'Luminosité', format: (v) => `${v} %`, oninput: sendBri });
  bri.input.id = 'detail-brightness';
  bri.row.hidden = !devices.some((d) => d.capabilities.brightness);

  const range = whiteRange(devices);
  const sendK = throttle((v) => send({ color_temperature_k: v }), 150);
  const temp = range ? slider({ min: range.min_k, max: range.max_k, step: 50, value: range.min_k, cls: 'temp', label: 'Blanc', format: (v) => `${v} K`, oninput: sendK }) : null;
  if (temp) temp.input.id = 'detail-temperature';
  const presets = range ? el('div', { class: 'chips' }, WHITE_PRESETS
    .filter(([k]) => k >= range.min_k - 100 && k <= range.max_k + 100)
    .map(([k, label]) => {
      const value = Math.min(range.max_k, Math.max(range.min_k, k));
      const b = el('button', { type: 'button', class: 'chip white', onclick: () => send({ color_temperature_k: value }) }, label);
      b.style.setProperty('--chip', css(kelvinToRgb(value)));
      return b;
    })) : null;
  const white = range ? el('div', { class: 'panel', id: 'detail-white' }, temp.row, presets) : null;

  const colored = devices.filter((d) => d.capabilities.color);
  const plain = devices.filter((d) => !d.capabilities.color);
  const sendColor = throttle((rgb) => send({ color_srgb: rgb }), 150);
  const wheel = colored.length ? colorWheel(sendColor) : null;
  const color = wheel ? el('div', { class: 'panel', id: 'detail-color' }, wheel.node,
    el('div', { class: 'chips' }, QUICK_COLORS.map((hex) => {
      const b = el('button', { type: 'button', class: 'chip dot', 'aria-label': `Couleur ${hex}`, onclick: () => { wheel.set(hexToRgb(hex)); send({ color_srgb: hexToRgb(hex) }); } });
      b.style.setProperty('--chip', hex);
      return b;
    })),
    plain.length ? el('p', { class: 'hint' }, `Sans couleur, donc inchangée${plain.length > 1 ? 's' : ''} : ${plain.map((d) => d.name).join(', ')}.`) : null) : null;

  let tab = wheel && (!white || colored.some((d) => isLit(d) && d.state.color_mode === 'color')) ? 'color' : 'white';
  const showTab = () => {
    if (white) white.hidden = tab !== 'white';
    if (color) color.hidden = tab !== 'color';
  };
  const tabs = white && color ? segmented([['white', 'Blanc'], ['color', 'Couleur']], tab, (v) => { tab = v; showTab(); }, 'Mode') : null;
  const unavailable = el('p', { class: 'notice warn', hidden: true });

  s.body.replaceChildren(...[
    el('div', { class: 'hero' }, glow, el('div', { class: 'hero-text' }, statusText, el('small', {}, target.detail)), power),
    unavailable, bri.row, tabs, white, color,
  ].filter(Boolean));
  s.foot.replaceChildren();
  showTab();

  const refresh = () => {
    const now = target.devices();
    const reachable = now.filter((d) => d.availability === 'connected');
    const lit = now.filter(isLit);
    // Une pièce affiche ses lampes allumées ; toutes éteintes, le dernier réglage de chacune.
    const shown = lit.length ? lit : now;
    s.title.textContent = target.title();
    power.checked = devices.length > 1 ? lit.length > 0 : Boolean(now[0]?.state.on);
    power.disabled = !reachable.length;
    for (const input of s.body.querySelectorAll('input[type=range], .chip, .wheel')) {
      input.toggleAttribute('disabled', !reachable.length);
      input.classList.toggle('disabled', !reachable.length);
    }
    const missing = now.filter((d) => d.availability !== 'connected');
    unavailable.hidden = !missing.length;
    unavailable.textContent = !missing.length ? '' : !reachable.length
      ? `${BADGES[missing[0].availability]} : les commandes sont suspendues.`
      : `Ne répond pas : ${missing.map((d) => d.name).join(', ')}.`;
    if (now.length === 1) {
      statusText.textContent = !reachable.length ? BADGES[now[0].availability] : lit.length ? 'Allumée' : 'Éteinte';
    } else {
      statusText.textContent = lit.length ? `${lit.length} allumée${lit.length > 1 ? 's' : ''} sur ${now.length}` : 'Tout est éteint';
    }
    const level = mean(shown.map((d) => d.state.brightness_pct).filter((v) => v != null));
    if (document.activeElement !== bri.input && level != null) {
      bri.input.value = level;
      bri.out.textContent = `${level} %`;
    }
    const kelvins = shown.filter((d) => d.state.color_mode !== 'color').map((d) => d.state.color_temperature_k).filter((v) => v != null);
    const kelvin = mean(kelvins.length ? kelvins : shown.map((d) => d.state.color_temperature_k).filter((v) => v != null));
    if (temp && document.activeElement !== temp.input && kelvin != null) {
      temp.input.value = kelvin;
      temp.out.textContent = `${kelvin} K`;
    }
    const painted = shown.find((d) => d.state.color && d.state.color_mode === 'color') ?? shown.find((d) => d.state.color);
    if (wheel && painted && !wheel.node.matches(':active')) wheel.set(xyToRgb(painted.state.color));
    glow.style.background = lit.length ? litGradient(lit) : 'transparent';
    glow.dataset.on = String(lit.length > 0);
  };
  refresh();
  lightSheet = { shows: (id) => target.devices().some((d) => d.id === id), refresh };
  s.dialog.addEventListener('close', () => { lightSheet = null; }, { once: true });
  openSheet(s);
}

function kindLabel(d) {
  const c = d.capabilities;
  if (c.color) return 'Couleur et blancs';
  if (c.color_temperature) return `Blancs ${c.color_temperature.min_k}–${c.color_temperature.max_k} K`;
  if (c.brightness) return 'Variation';
  return 'Marche / arrêt';
}

// ------------------------------------------------------------- réglages

function openRoomEditor(room) {
  const s = sheet('room-sheet');
  s.title.textContent = room ? 'Modifier la pièce' : 'Nouvelle pièce';
  let devices = room ? [...room.devices] : [];
  const name = el('input', { type: 'text', value: room?.name ?? '', maxLength: 40, placeholder: 'Salon, chambre…' });
  const list = el('div', { class: 'checklist' }, [...state.devices.values()].map((d) => {
    const current = roomOf(d.id);
    const box = el('input', {
      type: 'checkbox', checked: devices.includes(d.id),
      onchange: () => { devices = box.checked ? [...devices, d.id] : devices.filter((x) => x !== d.id); },
    });
    const note = current && current.id !== room?.id ? `dans ${current.name}` : '';
    return el('label', { class: 'check' }, box, el('span', {}, d.name), el('small', {}, note));
  }));
  s.body.replaceChildren(field('Nom', name), el('div', { class: 'field' }, el('span', { class: 'field-label' }, 'Lampes'), list),
    el('p', { class: 'hint' }, 'Une lampe appartient à une seule pièce. Supprimer une pièce supprime aussi ses scènes et la retire des couvre-feux et des boutons.'));
  let armed = false;
  const remove = room ? el('button', {
    type: 'button', class: 'btn danger',
    onclick: async () => {
      if (!armed) {
        armed = true;
        remove.lastChild.textContent = 'Confirmer';
        setTimeout(() => { armed = false; remove.lastChild.textContent = 'Supprimer'; }, 3000);
        return;
      }
      if (await attempt(() => call(`/api/rooms/${room.id}`, { method: 'DELETE' })) !== undefined) {
        s.dialog.close();
        await attempt(() => Promise.all([loadRooms(), loadScenes()]));
      }
    },
  }, icon('trash'), el('span', {}, 'Supprimer')) : null;
  if (remove) s.body.append(remove);
  s.foot.replaceChildren(el('button', {
    type: 'button', class: 'btn primary',
    onclick: async () => {
      const body = { name: name.value, devices };
      const saved = await attempt(() => call(room ? `/api/rooms/${room.id}` : '/api/rooms', { method: room ? 'PUT' : 'POST', body }));
      if (saved) { s.dialog.close(); await attempt(loadRooms); }
    },
  }, icon('check'), 'Enregistrer'));
  openSheet(s);
  name.focus();
}

function openRename(d) {
  const s = sheet('rename-sheet');
  s.title.textContent = 'Renommer la lampe';
  const name = el('input', { type: 'text', value: d.name, maxLength: 40 });
  const save = async (value) => {
    if (await attempt(() => call(`/api/devices/${encodeURIComponent(d.id)}`, { method: 'PATCH', body: { name: value } }))) {
      s.dialog.close();
      await attempt(loadDevices);
    }
  };
  s.body.replaceChildren(field('Nom', name), el('p', { class: 'hint' }, `Identifiant : ${d.id}`));
  s.foot.replaceChildren(
    el('button', { type: 'button', class: 'btn ghost', onclick: () => save(null) }, "Nom d'origine"),
    el('button', { type: 'button', class: 'btn primary', onclick: () => save(name.value) }, icon('check'), 'Enregistrer'),
  );
  openSheet(s);
}

function renderSettings(s) {
  const st = state.status;
  const rooms = el('div', { class: 'list' }, state.rooms.map((r) => el('div', { class: 'list-row' },
    el('div', {}, el('strong', {}, r.name), el('small', {}, `${r.devices.length} lampe${r.devices.length > 1 ? 's' : ''}`)),
    iconButton('edit', `Modifier ${r.name}`, () => openRoomEditor(r)))));
  const lamps = el('div', { class: 'list' }, [...state.devices.values()].map((d) => {
    const dot = el('span', { class: 'dot', 'aria-hidden': 'true' });
    dot.style.background = css(lampRgb(d.state));
    return el('div', { class: 'list-row' }, dot,
      el('div', {}, el('strong', {}, d.name), el('small', {}, `${kindLabel(d)} · ${roomOf(d.id)?.name ?? 'sans pièce'}`)),
      iconButton('edit', `Renommer ${d.name}`, () => openRename(d)));
  }));
  const info = st ? el('dl', { class: 'facts' },
    el('dt', {}, 'Version'), el('dd', {}, st.version),
    el('dt', {}, 'Contrôleur'), el('dd', {}, st.backend === 'sim' ? 'Simulé (aucune ampoule réelle)' : 'Matter'),
    el('dt', {}, 'Heure du Pi'), el('dd', {}, `${new Intl.DateTimeFormat('fr-CH', { dateStyle: 'medium', timeStyle: 'short', timeZone: st.time_zone || undefined }).format(st.now_ms)} (${st.time_zone ?? '?'})`),
    el('dt', {}, 'Synchronisation'), el('dd', { class: st.time_synchronized ? 'ok' : 'warn' }, st.time_synchronized ? 'Heure synchronisée' : 'Non synchronisée : réveils suspendus'),
    el('dt', {}, 'En service depuis'), el('dd', {}, `${Math.floor(st.uptime_s / 3600)} h ${Math.floor((st.uptime_s % 3600) / 60)} min`),
    el('dt', {}, 'Mémoire du service'), el('dd', {}, st.rss_kib ? `${(st.rss_kib / 1024).toFixed(1)} Mio` : 'non mesurée'),
  ) : el('p', { class: 'hint' }, 'État du service indisponible.');
  const sim = st?.backend === 'sim' ? el('div', { class: 'list' }, [...state.devices.values()].map((d) => {
    const select = el('select', {
      'aria-label': `Disponibilité simulée de ${d.name}`,
      onchange: () => attempt(async () => setDevice(await call(`/api/sim/devices/${encodeURIComponent(d.id)}/availability`, { method: 'PUT', body: { availability: select.value } }))),
    }, Object.entries(BADGES).map(([v, label]) => el('option', { value: v, selected: d.availability === v }, label)));
    return el('div', { class: 'list-row' }, el('strong', {}, d.name), select);
  })) : null;

  s.body.replaceChildren(...[
    el('h3', { class: 'sub' }, 'Pièces'), rooms,
    el('button', { type: 'button', class: 'btn wide', onclick: () => openRoomEditor(null) }, icon('plus'), 'Nouvelle pièce'),
    el('h3', { class: 'sub' }, 'Lampes'), lamps,
    el('h3', { class: 'sub' }, 'Boutons et capteurs'), accessoryList(),
    el('h3', { class: 'sub' }, 'Service'), info,
    sim ? el('h3', { class: 'sub' }, 'Simulation') : null, sim,
    el('h3', { class: 'sub' }, 'Accès'),
    el('button', {
      type: 'button', class: 'btn ghost wide',
      onclick: () => { forgetToken(); toast('Jeton oublié sur ce téléphone.'); location.reload(); },
    }, 'Oublier le jeton sur ce téléphone'),
  ].filter(Boolean));
}

let settingsOpen = false;

function openSettings() {
  const s = sheet('settings-sheet', { full: true });
  s.title.textContent = 'Réglages';
  s.foot.replaceChildren();
  renderSettings(s);
  settingsOpen = true;
  s.dialog.addEventListener('close', () => { settingsOpen = false; }, { once: true });
  openSheet(s);
  attempt(loadStatus);
}

// ------------------------------------------------------------ navigation

let currentView = 'maison';

function show(view) {
  currentView = TITLES[view] ? view : 'maison';
  for (const v of Object.keys(TITLES)) $(`#view-${v}`).hidden = v !== currentView;
  for (const a of document.querySelectorAll('.tabs a')) {
    if (a.dataset.view === currentView) a.setAttribute('aria-current', 'page');
    else a.removeAttribute('aria-current');
  }
  $('#view-title').textContent = TITLES[currentView];
  render(currentView);
}

function render(view = currentView) {
  if (view === 'maison') renderHome();
  else if (view === 'scenes') renderScenesView($('#view-scenes'));
  else if (view === 'reveils') renderAlarmsView($('#view-reveils'));
}

/** Changements fréquents : ils ne reconstruisent ni la page ni les réglages ouverts. */
const LIVE = new Set(['device', 'accessory', 'press']);

subscribe((topic, detail) => {
  if (topic === 'device') {
    const card = cards.get(detail.id);
    if (card) paintCard(card, detail);
    updateRoomHeads();
    if (lightSheet?.shows(detail.id)) lightSheet.refresh();
  } else if (topic === 'accessory') {
    accessoryChanged(detail);
  } else if (topic === 'press') {
    showPress(detail);
  } else if (topic === 'status') {
    // L'heure et la synchronisation ne concernent que les réveils.
    if (currentView === 'reveils') render();
  } else {
    render();
  }
  if (settingsOpen && !LIVE.has(topic)) renderSettings(sheet('settings-sheet', { full: true }));
});

// ------------------------------------------------------------ direct

function setConn(label, value) {
  const c = $('#conn');
  c.textContent = label;
  c.dataset.state = value;
}

const RELOAD = { rooms: loadRooms, scenes: loadScenes, alarms: loadAlarms, curfews: loadCurfews, presence: loadPresence, devices: loadDevices, accessories: loadAccessories };

function handleEvent(raw) {
  let name = 'message';
  const data = [];
  for (const line of raw.split('\n')) {
    if (line.startsWith('event:')) name = line.slice(6).trim();
    else if (line.startsWith('data:')) data.push(line.slice(5).trimStart());
  }
  let payload = null;
  try { payload = data.length ? JSON.parse(data.join('\n')) : null; } catch { /* évènement illisible : ignoré */ }
  if (name === 'resync') {
    attempt(loadAll);
  } else if (name === 'device' && payload?.device) {
    setDevice(payload.device);
  } else if (name === 'accessory' && payload?.accessory) {
    setAccessory(payload.accessory);
  } else if (name === 'press' && payload) {
    emit('press', payload);
  } else if (name === 'runs' && Array.isArray(payload)) {
    state.runs = payload;
    refreshRuns();
  } else if (name === 'catalog' && RELOAD[payload?.topic]) {
    attempt(RELOAD[payload.topic]);
    if (payload.topic === 'rooms') attempt(loadScenes);
  }
}

/** Flux d'événements via fetch (EventSource ne permet pas l'en-tête Authorization). */
async function listen() {
  for (;;) {
    try {
      setConn('Connexion…', 'wait');
      let buffer = '';
      await readEvents(async () => {
        await loadAll();
        setConn('En direct', 'ok');
        runShortcut();
      }, (text) => {
        buffer = (buffer + text).replace(/\r\n/g, '\n');
        let end;
        while ((end = buffer.indexOf('\n\n')) >= 0) {
          handleEvent(buffer.slice(0, end));
          buffer = buffer.slice(end + 2);
        }
      });
    } catch { /* on retente ci-dessous */ }
    setConn('Hors ligne', 'off');
    await sleep(3000);
  }
}

// ------------------------------------------------------- raccourcis de l'icône

// Appui long sur l'icône de l'application (manifeste) : elle s'ouvre sur « /?action=… ». L'action
// part une fois les lampes connues, une seule fois : l'adresse est aussitôt ramenée à « / ».
const SHORTCUTS = { eteindre: ['Tout éteindre', allOff], allumer: ['Tout allumer', allOn] };
let pendingShortcut = null;
{
  const params = new URLSearchParams(location.search);
  if (params.has('action')) {
    pendingShortcut = SHORTCUTS[params.get('action')] ?? null;
    history.replaceState(null, '', `/${location.hash}`);
  }
}

function runShortcut() {
  if (!pendingShortcut) return;
  const [label, action] = pendingShortcut;
  pendingShortcut = null;
  const n = state.devices.size;
  toast(n ? `${label} : ${n} lampe${n > 1 ? 's' : ''}` : 'Aucune lampe.');
  action();
}

// ------------------------------------------------------------ démarrage

// Ouvert par le nom Tailscale du Pi (accès à distance) : repère dans l'en-tête et le titre.
if (location.hostname.endsWith('.ts.net')) {
  $('#remote').hidden = false;
  document.title = 'Localux à distance';
}
$('#open-settings').append(icon('settings'));
$('#open-settings').addEventListener('click', openSettings);
const TAB_ICONS = { maison: 'home', scenes: 'scenes', reveils: 'alarm' };
for (const a of document.querySelectorAll('.tabs a')) a.prepend(icon(TAB_ICONS[a.dataset.view]));
window.addEventListener('hashchange', () => show(location.hash.slice(1)));
show(location.hash.slice(1) || 'maison');

// Rafraîchit l'heure du Pi (réveils, réglages) de temps en temps, sans écrire quoi que ce soit.
setInterval(() => { if (document.visibilityState === 'visible') attempt(loadStatus); }, 60000);

if ('serviceWorker' in navigator) {
  navigator.serviceWorker.register('/sw.js').catch(() => { /* contexte non sécurisé ou refusé */ });
}
listen();

// Accès en lecture pour les outils de contrôle et le débogage.
window.localux = { state };
