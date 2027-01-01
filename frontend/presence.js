// Extinction au départ : le Pi éteint les pièces choisies quand le téléphone a quitté le Wi-Fi.

import { call, loadPresence, state } from './state.js';
import { attempt, el, field, formatDay, formatTime, icon, openSheet, segmented, sheet, switchInput, toast } from './ui.js';

const DELAYS = [5, 10, 15, 30];

function definitionOf(p) {
  return { enabled: p.enabled, phone: p.phone, delay_min: p.delay_min, rooms: p.rooms };
}

function statusText(p) {
  if (!p.enabled) return p.rooms.length ? 'Désactivé' : 'Désactivé : aucune pièce';
  if (p.presence === 'unknown') return 'Téléphone pas encore vu sur le Wi-Fi';
  const tz = state.status?.time_zone || undefined;
  const since = `${formatDay(p.since_ms, Date.now(), tz)} à ${formatTime(p.since_ms, tz)}`;
  return p.presence === 'home' ? 'Téléphone vu sur le Wi-Fi' : `Lampes éteintes au départ, ${since}`;
}

function card(p) {
  const names = p.rooms.map((id) => state.rooms.find((r) => r.id === id)?.name).filter(Boolean);
  const toggle = switchInput({
    checked: p.enabled, 'aria-label': 'Activer l’extinction au départ', disabled: !p.enabled && !p.rooms.length,
    onclick: (e) => e.stopPropagation(),
    onchange: async () => {
      const body = { ...definitionOf(p), enabled: toggle.checked };
      if (!(await attempt(() => call('/api/presence', { method: 'PUT', body })))) toggle.checked = !toggle.checked;
      await attempt(loadPresence);
    },
  });
  return el('article', { class: `alarm curfew presence${p.enabled ? '' : ' off'}` },
    el('button', { type: 'button', class: 'alarm-open', 'aria-label': 'Modifier l’extinction au départ', onclick: openPresenceEditor },
      el('span', { class: 'alarm-time' }, `${p.delay_min} min`),
      el('span', { class: 'alarm-name' }, 'après le départ'),
      el('span', { class: 'alarm-days' }, names.join(', ') || 'aucune pièce'),
      el('span', { class: 'alarm-next' }, statusText(p))),
    toggle);
}

/** Section « Extinction au départ » de l'onglet Horaires. */
export function presenceSection() {
  const p = state.presence;
  if (!p) return [];
  const noRoom = !state.rooms.length;
  return [
    el('h2', { class: 'section-title' }, 'Extinction au départ'),
    ...(p.phone
      ? [el('div', { class: 'alarm-list' }, card(p))]
      : [
        el('p', { class: 'empty-hint' }, 'Quand votre téléphone quitte le Wi-Fi de la maison, le Pi éteint les lampes des pièces choisies. Aucune position n’est utilisée.'),
        el('button', { type: 'button', class: 'btn wide', disabled: noRoom, onclick: openPresenceEditor }, icon('plus'), 'Configurer'),
        noRoom ? el('p', { class: 'hint' }, 'L’extinction porte sur des pièces : créez-en une dans Réglages.') : null,
      ]),
  ];
}

function openPresenceEditor() {
  const known = new Set(state.rooms.map((r) => r.id));
  const first = !state.presence.phone;
  const p = { ...definitionOf(state.presence), rooms: state.presence.rooms.filter((id) => known.has(id)) };
  if (first) Object.assign(p, { enabled: true, rooms: state.rooms.map((r) => r.id) });
  const s = sheet('presence-sheet', { full: true });
  s.title.textContent = 'Extinction au départ';

  const phone = el('input', {
    type: 'text', inputMode: 'decimal', value: p.phone ?? '', placeholder: '192.168.1.20', maxLength: 15, autocomplete: 'off',
    oninput: () => { p.phone = phone.value.trim().replaceAll(',', '.'); },
  });
  const delays = DELAYS.includes(p.delay_min) ? DELAYS : [...DELAYS, p.delay_min].sort((a, b) => a - b);
  const delay = segmented(delays.map((d) => [d, `${d} min`]), p.delay_min, (v) => { p.delay_min = v; }, 'Délai');
  const rooms = el('div', { class: 'checklist' }, state.rooms.map((r) => {
    const box = el('input', {
      type: 'checkbox', checked: p.rooms.includes(r.id),
      onchange: () => { p.rooms = box.checked ? [...p.rooms, r.id] : p.rooms.filter((x) => x !== r.id); },
    });
    const n = r.devices.length;
    return el('label', { class: 'check' }, box, el('span', {}, r.name), el('small', {}, `${n} lampe${n > 1 ? 's' : ''}`));
  }));

  s.body.replaceChildren(
    field('Adresse IP du téléphone', phone),
    el('p', { class: 'hint' }, 'Elle est affichée dans les détails du réseau Wi-Fi, dans les paramètres du téléphone. Si la box lui en donne une autre, il faut la changer ici.'),
    el('div', { class: 'field' }, el('span', { class: 'field-label' }, 'Délai avant l’extinction'), delay),
    el('div', { class: 'field' }, el('span', { class: 'field-label' }, 'Pièces à éteindre'), rooms),
    el('p', { class: 'hint' }, 'Le Pi cherche le téléphone toutes les 30 secondes et éteint après ce délai sans réponse, une seule fois par départ. Il ne rallume rien au retour.'),
    el('p', { class: 'hint' }, 'Couper le Wi-Fi du téléphone ou vider sa batterie compte comme un départ. Une personne restée dans une pièce choisie serait dans le noir.'),
  );
  s.foot.replaceChildren(el('button', {
    type: 'button', class: 'btn primary',
    onclick: async () => {
      if (!/^\d{1,3}(\.\d{1,3}){3}$/.test(p.phone ?? '') || p.phone.split('.').some((n) => Number(n) > 255)) { toast('Adresse IP invalide.'); return; }
      if (!p.rooms.length) { toast('Choisissez au moins une pièce.'); return; }
      if (await attempt(() => call('/api/presence', { method: 'PUT', body: p }))) { s.dialog.close(); await attempt(loadPresence); }
    },
  }, icon('check'), 'Enregistrer'));
  openSheet(s);
}
