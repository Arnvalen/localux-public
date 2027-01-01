// Briques d'interface : création d'éléments, icônes, feuilles, roue des couleurs, formats.

import { css, hsvToRgb, rgbToHsv } from './color.js';

/** Crée un élément : `el('button', { class: 'x', onclick }, 'texte', enfant)`. */
export function el(tag, props = {}, ...children) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (v == null || v === false) continue;
    if (k === 'class') node.className = v;
    else if (k === 'text') node.textContent = v;
    else if (k === 'dataset') Object.assign(node.dataset, v);
    else if (k.startsWith('on') && typeof v === 'function') node.addEventListener(k.slice(2), v);
    else if (k.startsWith('aria-') || k === 'role' || k === 'for') node.setAttribute(k, v === true ? 'true' : v);
    else if (k in node) node[k] = v;
    else node.setAttribute(k, v === true ? '' : v);
  }
  for (const child of children.flat()) {
    if (child == null || child === false) continue;
    node.append(child instanceof Node ? child : String(child));
  }
  return node;
}

const ICONS = {
  home: '<path d="M3 11.5 12 4l9 7.5"/><path d="M5.5 10v10h13V10"/><path d="M10 20v-5h4v5"/>',
  scenes: '<path d="M12 3l1.9 4.6L18.5 9.5l-4.6 1.9L12 16l-1.9-4.6L5.5 9.5l4.6-1.9z"/><path d="M18.5 14.5l.9 2.1 2.1.9-2.1.9-.9 2.1-.9-2.1-2.1-.9 2.1-.9z"/>',
  alarm: '<path d="M3 19h18"/><path d="M6.5 19a5.5 5.5 0 0 1 11 0"/><path d="M12 6.5v3M5.4 10.4l2 2M18.6 10.4l-2 2"/>',
  settings: '<path d="M4 6h9M17 6h3M4 12h3M11 12h9M4 18h11M19 18h1"/><circle cx="15" cy="6" r="2"/><circle cx="9" cy="12" r="2"/><circle cx="17" cy="18" r="2"/>',
  bulb: '<path d="M9.5 18h5M10.5 21h3"/><path d="M12 3a6 6 0 0 0-3.6 10.8c.7.6 1.1 1.3 1.1 2.1v.1h5v-.1c0-.8.4-1.5 1.1-2.1A6 6 0 0 0 12 3z"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  close: '<path d="M6 6l12 12M18 6 6 18"/>',
  play: '<path d="M8 5.5v13l10.5-6.5z" fill="currentColor" stroke="none"/>',
  stop: '<rect x="6.5" y="6.5" width="11" height="11" rx="2" fill="currentColor" stroke="none"/>',
  more: '<circle cx="5.5" cy="12" r="1.7" fill="currentColor" stroke="none"/><circle cx="12" cy="12" r="1.7" fill="currentColor" stroke="none"/><circle cx="18.5" cy="12" r="1.7" fill="currentColor" stroke="none"/>',
  power: '<path d="M12 3.5V11"/><path d="M6.6 7a7.5 7.5 0 1 0 10.8 0"/>',
  edit: '<path d="M4 20h4l10.5-10.5-4-4L4 16z"/><path d="M13.5 6.5l4 4"/>',
  trash: '<path d="M4.5 7h15M9.5 7V4.5h5V7M6.5 7l1 13h9l1-13"/>',
  check: '<path d="M5 12.5l4.5 4.5L19 7.5"/>',
  palette: '<path d="M12 3.5a8.5 8.5 0 1 0 0 17c1.4 0 1.9-.9 1.6-1.9-.4-1.3.3-2.4 1.7-2.4h1.9a3.3 3.3 0 0 0 3.3-3.4C20.4 7.5 16.7 3.5 12 3.5z"/><circle cx="7.8" cy="11.5" r="1.1" fill="currentColor" stroke="none"/><circle cx="11" cy="7.7" r="1.1" fill="currentColor" stroke="none"/><circle cx="15.7" cy="9.2" r="1.1" fill="currentColor" stroke="none"/>',
  air: '<path d="M3 9h10.5a2.5 2.5 0 1 0-2.4-3.2M3 13h15a2.7 2.7 0 1 1-2.6 3.4M3 17h7.5a2 2 0 1 1-1.9 2.6"/>',
  remote: '<rect x="7" y="3" width="10" height="18" rx="3"/><path d="M7 12h10M11 7.5h2M11 16.5h2"/>',
  sun: '<circle cx="12" cy="12" r="4"/><path d="M12 2.5v2M12 19.5v2M2.5 12h2M19.5 12h2M5.3 5.3l1.4 1.4M17.3 17.3l1.4 1.4M5.3 18.7l1.4-1.4M17.3 6.7l1.4-1.4"/>',
};

/** Icône SVG en ligne (formes fixes, aucun contenu externe). */
export function icon(name, cls = 'icon') {
  const span = document.createElement('span');
  span.className = cls;
  span.setAttribute('aria-hidden', 'true');
  span.innerHTML = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">${ICONS[name]}</svg>`;
  return span;
}

export function iconButton(name, label, onclick, cls = 'icon-btn') {
  return el('button', { type: 'button', class: cls, 'aria-label': label, title: label, onclick }, icon(name));
}

const toastEl = () => document.getElementById('toast');

export function toast(message) {
  const t = toastEl();
  t.textContent = message;
  t.hidden = false;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => { t.hidden = true; }, 4000);
}

/** Appelle `fn` au plus toutes les `ms` ms, avec la dernière valeur reçue. */
export function throttle(fn, ms) {
  let timer = null;
  let pending;
  return (value) => {
    pending = value;
    if (timer) return;
    timer = setTimeout(() => { timer = null; fn(pending); }, ms);
  };
}

/** Exécute une action réseau et affiche son erreur éventuelle. */
export async function attempt(action) {
  try {
    return await action();
  } catch (e) {
    toast(e.message || 'Erreur');
    return undefined;
  }
}

// ------------------------------------------------------------------ feuilles

/**
 * Feuille modale (bas d'écran sur téléphone). Renvoie { dialog, body, title, foot }.
 * Le contenu est reconstruit à chaque ouverture par l'appelant.
 */
export function sheet(id, { full = false } = {}) {
  let dialog = document.getElementById(id);
  if (!dialog) {
    const title = el('h2', { class: 'sheet-title' });
    const body = el('div', { class: 'sheet-body' });
    const foot = el('div', { class: 'sheet-foot' });
    dialog = el('dialog', { id, class: full ? 'sheet full' : 'sheet', 'aria-labelledby': `${id}-title` },
      el('header', { class: 'sheet-head' }, title, iconButton('close', 'Fermer', () => dialog.close())),
      body, foot);
    title.id = `${id}-title`;
    // Un appui sur le fond ferme la feuille.
    dialog.addEventListener('click', (e) => { if (e.target === dialog) dialog.close(); });
    document.body.append(dialog);
  }
  return {
    dialog,
    title: dialog.querySelector('.sheet-title'),
    body: dialog.querySelector('.sheet-body'),
    foot: dialog.querySelector('.sheet-foot'),
  };
}

export function openSheet(s) {
  if (!s.dialog.open) s.dialog.showModal();
}

/** Champ étiqueté. */
export function field(label, control, extra) {
  return el('label', { class: 'field' }, el('span', { class: 'field-label' }, label, extra), control);
}

/** Interrupteur accessible. */
export function switchInput(props = {}) {
  return el('input', { type: 'checkbox', class: 'switch', role: 'switch', ...props });
}

/** Choix exclusif en boutons. `options` : [[valeur, libellé]]. */
export function segmented(options, value, onchange, label) {
  const group = el('div', { class: 'segmented', role: 'radiogroup', 'aria-label': label });
  const render = (current) => {
    for (const b of group.children) b.setAttribute('aria-checked', String(b.dataset.value === String(current)));
  };
  for (const [v, text] of options) {
    group.append(el('button', {
      type: 'button', role: 'radio', dataset: { value: String(v) },
      onclick: () => { render(v); onchange(v); },
    }, text));
  }
  render(value);
  return group;
}

/** Puces à bascule. `options` : [[valeur, libellé, titre]]. */
export function chips(options, selected, onchange) {
  const set = new Set(selected);
  const group = el('div', { class: 'chips' });
  for (const [v, text, title] of options) {
    const b = el('button', {
      type: 'button', class: 'chip', title, 'aria-pressed': String(set.has(v)),
      onclick: () => {
        if (set.has(v)) set.delete(v); else set.add(v);
        b.setAttribute('aria-pressed', String(set.has(v)));
        onchange([...set]);
      },
    }, text);
    group.append(b);
  }
  return group;
}

/** Curseur avec valeur affichée. */
export function slider({ min, max, step = 1, value, cls = '', format = (v) => v, oninput, label }) {
  const out = el('output', {}, format(value));
  const input = el('input', { type: 'range', min, max, step, value, class: cls, 'aria-label': label });
  input.addEventListener('input', () => { out.textContent = format(Number(input.value)); oninput?.(Number(input.value)); });
  return { input, out, row: field(label, input, out) };
}

// --------------------------------------------------------- roue des couleurs

/** Roue teinte/saturation au doigt ; `onpick([r, g, b])` à chaque mouvement. */
export function colorWheel(onpick) {
  const dot = el('span', { class: 'wheel-dot' });
  const wheel = el('div', { class: 'wheel', role: 'slider', tabindex: 0, 'aria-label': 'Roue des couleurs', 'aria-valuemin': 0, 'aria-valuemax': 360 }, dot);
  let hue = 30;
  let sat = 0.8;
  const place = () => {
    const a = (hue * Math.PI) / 180;
    dot.style.left = `${50 + 50 * sat * Math.sin(a)}%`;
    dot.style.top = `${50 - 50 * sat * Math.cos(a)}%`;
    dot.style.background = css(hsvToRgb(hue, sat, 1));
    wheel.setAttribute('aria-valuenow', String(Math.round(hue)));
  };
  const emitPick = () => { place(); onpick(hsvToRgb(hue, sat, 1)); };
  const pick = (e) => {
    const r = wheel.getBoundingClientRect();
    const dx = e.clientX - (r.left + r.width / 2);
    const dy = e.clientY - (r.top + r.height / 2);
    hue = ((Math.atan2(dx, -dy) * 180) / Math.PI + 360) % 360;
    sat = Math.min(1, Math.hypot(dx, dy) / (r.width / 2));
    emitPick();
  };
  wheel.addEventListener('pointerdown', (e) => { wheel.setPointerCapture(e.pointerId); pick(e); });
  wheel.addEventListener('pointermove', (e) => { if (wheel.hasPointerCapture(e.pointerId)) pick(e); });
  wheel.addEventListener('keydown', (e) => {
    const moves = { ArrowRight: [10, 0], ArrowLeft: [-10, 0], ArrowUp: [0, 0.1], ArrowDown: [0, -0.1] };
    const m = moves[e.key];
    if (!m) return;
    e.preventDefault();
    hue = (hue + m[0] + 360) % 360;
    sat = Math.min(1, Math.max(0, sat + m[1]));
    emitPick();
  });
  place();
  return {
    node: wheel,
    set(rgb) { [hue, sat] = rgbToHsv(rgb); place(); },
  };
}

// ------------------------------------------------------------------ formats

export const DAY_LETTERS = ['L', 'M', 'M', 'J', 'V', 'S', 'D'];
export const DAY_NAMES = ['lundi', 'mardi', 'mercredi', 'jeudi', 'vendredi', 'samedi', 'dimanche'];
const DAY_SHORT = ['lun', 'mar', 'mer', 'jeu', 'ven', 'sam', 'dim'];

export function formatDays(days) {
  const set = [...days].sort();
  if (set.length === 0) return 'Une fois';
  if (set.length === 7) return 'Tous les jours';
  if (set.join() === '1,2,3,4,5') return 'Du lundi au vendredi';
  if (set.join() === '6,7') return 'Le week-end';
  return set.map((d) => DAY_SHORT[d - 1]).join(', ');
}

export function formatDuration(ms) {
  const min = Math.round(ms / 60000);
  if (min < 1) return `${Math.round(ms / 1000)} s`;
  if (min < 60) return `${min} min`;
  const h = Math.floor(min / 60);
  return min % 60 ? `${h} h ${min % 60}` : `${h} h`;
}

/** Heure locale du service (fuseau du Pi), « 06:30 ». */
export function formatTime(ms, timeZone) {
  return new Intl.DateTimeFormat('fr-CH', { hour: '2-digit', minute: '2-digit', timeZone }).format(ms);
}

/** « aujourd'hui », « demain » ou le jour de la semaine, dans le fuseau du service. */
export function formatDay(ms, nowMs, timeZone) {
  const day = (t) => new Intl.DateTimeFormat('en-CA', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit' }).format(t);
  if (day(ms) === day(nowMs)) return "aujourd'hui";
  if (day(ms) === day(nowMs + 86400000)) return 'demain';
  return new Intl.DateTimeFormat('fr-CH', { weekday: 'long', day: 'numeric', month: 'long', timeZone }).format(ms);
}
