// Couvre-feux : à heure fixe, le Pi éteint les lampes des pièces choisies, téléphone fermé.

import { call, loadCurfews, state } from './state.js';
import {
  DAY_LETTERS, DAY_NAMES, attempt, chips, el, field, formatDay, formatDays, formatTime, icon, openSheet, sheet, switchInput,
  toast,
} from './ui.js';

const ALL_DAYS = [1, 2, 3, 4, 5, 6, 7];

function roomNames(curfew) {
  const names = curfew.rooms.map((id) => state.rooms.find((r) => r.id === id)?.name).filter(Boolean);
  return names.length ? names.join(', ') : 'aucune pièce';
}

function nextText(curfew) {
  if (!curfew.enabled) return curfew.rooms.length ? 'Désactivé' : 'Désactivé : plus aucune pièce';
  if (!curfew.next_ms) return 'Aucune extinction prévue';
  const tz = state.status?.time_zone || undefined;
  return `Prochaine extinction : ${formatDay(curfew.next_ms, Date.now(), tz)} à ${formatTime(curfew.next_ms, tz)}`;
}

function definitionOf(c) {
  return { name: c.name, enabled: c.enabled, time: c.time, days: c.days, rooms: c.rooms };
}

function curfewCard(curfew) {
  const toggle = switchInput({
    checked: curfew.enabled, 'aria-label': `Activer ${curfew.name}`,
    disabled: !curfew.enabled && !curfew.rooms.length,
    onclick: (e) => e.stopPropagation(),
    onchange: async () => {
      const body = definitionOf(curfew);
      body.enabled = toggle.checked;
      if (!(await attempt(() => call(`/api/curfews/${curfew.id}`, { method: 'PUT', body })))) toggle.checked = !toggle.checked;
      await attempt(loadCurfews);
    },
  });
  return el('article', { class: `alarm curfew${curfew.enabled ? '' : ' off'}` },
    el('button', { type: 'button', class: 'alarm-open', 'aria-label': `Modifier ${curfew.name}`, onclick: () => openCurfewEditor(curfew) },
      el('span', { class: 'alarm-time' }, curfew.time),
      el('span', { class: 'alarm-name' }, curfew.name),
      el('span', { class: 'alarm-days' }, `${formatDays(curfew.days)} · ${roomNames(curfew)}`),
      el('span', { class: 'alarm-next' }, nextText(curfew))),
    toggle);
}

/** Section « Couvre-feux » de l'onglet Horaires. */
export function curfewSection() {
  const noRoom = !state.rooms.length;
  return [
    el('h2', { class: 'section-title' }, 'Couvre-feux'),
    state.curfews.length
      ? el('div', { class: 'alarm-list' }, state.curfews.map(curfewCard))
      : el('p', { class: 'empty-hint' }, 'Aucun couvre-feu. À l’heure choisie, le Pi éteint les lampes des pièces choisies, même téléphone fermé.'),
    el('button', { type: 'button', class: 'btn wide', disabled: noRoom, onclick: () => openCurfewEditor(null) }, icon('plus'), 'Nouveau couvre-feu'),
    noRoom ? el('p', { class: 'hint' }, 'Un couvre-feu porte sur des pièces : créez-en une dans Réglages.') : null,
  ];
}

/** Éditeur de couvre-feu (`null` pour en créer un). */
export function openCurfewEditor(curfew) {
  const known = new Set(state.rooms.map((r) => r.id));
  const c = curfew
    ? { ...definitionOf(curfew), rooms: curfew.rooms.filter((id) => known.has(id)) }
    : { name: 'Couvre-feu', enabled: true, time: '23:00', days: [...ALL_DAYS], rooms: state.rooms.map((r) => r.id) };
  const s = sheet('curfew-sheet', { full: true });
  s.title.textContent = curfew ? 'Modifier le couvre-feu' : 'Nouveau couvre-feu';

  const time = el('input', { type: 'time', value: c.time, class: 'time-input', required: true, oninput: () => { c.time = time.value; } });
  const name = el('input', { type: 'text', value: c.name, maxLength: 40, oninput: () => { c.name = name.value; } });
  const daysText = () => (c.days.length ? formatDays(c.days) : 'Aucun jour');
  const daysNote = el('small', { class: 'hint' }, daysText());
  const days = chips(DAY_LETTERS.map((l, i) => [i + 1, l, DAY_NAMES[i]]), c.days, (v) => { c.days = v.sort(); daysNote.textContent = daysText(); });
  const rooms = el('div', { class: 'checklist' }, state.rooms.map((r) => {
    const box = el('input', {
      type: 'checkbox', checked: c.rooms.includes(r.id),
      onchange: () => { c.rooms = box.checked ? [...c.rooms, r.id] : c.rooms.filter((x) => x !== r.id); },
    });
    const n = r.devices.length;
    return el('label', { class: 'check' }, box, el('span', {}, r.name), el('small', {}, `${n} lampe${n > 1 ? 's' : ''}`));
  }));

  s.body.replaceChildren(
    el('div', { class: 'time-row' }, time, el('p', { class: 'hint' }, 'Heure d’extinction.')),
    field('Nom', name),
    el('div', { class: 'field' }, el('span', { class: 'field-label' }, 'Jours', daysNote), days),
    el('div', { class: 'field' }, el('span', { class: 'field-label' }, 'Pièces'), rooms),
    el('p', { class: 'hint' }, 'À l’heure dite, le Pi éteint toutes les lampes de ces pièces, même téléphone fermé, et arrête une scène qui tournait sur elles. On peut les rallumer ensuite. Si le Pi était arrêté à cette heure-là, il éteint à son retour, dans la demi-heure qui suit.'),
    el('p', { class: 'hint' }, 'Après minuit, cochez le jour qui commence : 00:30 le samedi, c’est la nuit de vendredi à samedi.'),
  );

  const save = el('button', {
    type: 'button', class: 'btn primary',
    onclick: async () => {
      if (!/^\d{2}:\d{2}$/.test(c.time)) { toast('Heure invalide.'); return; }
      if (!c.days.length) { toast('Choisissez au moins un jour.'); return; }
      if (!c.rooms.length) { toast('Choisissez au moins une pièce.'); return; }
      const saved = await attempt(() => call(curfew ? `/api/curfews/${curfew.id}` : '/api/curfews', { method: curfew ? 'PUT' : 'POST', body: c }));
      if (saved) { s.dialog.close(); await attempt(loadCurfews); }
    },
  }, icon('check'), 'Enregistrer');
  let armed = false;
  const remove = curfew ? el('button', {
    type: 'button', class: 'btn danger',
    onclick: async () => {
      if (!armed) {
        armed = true;
        remove.lastChild.textContent = 'Confirmer';
        setTimeout(() => { armed = false; remove.lastChild.textContent = 'Supprimer'; }, 3000);
        return;
      }
      if (await attempt(() => call(`/api/curfews/${curfew.id}`, { method: 'DELETE' })) !== undefined) {
        s.dialog.close();
        await attempt(loadCurfews);
      }
    },
  }, icon('trash'), el('span', {}, 'Supprimer')) : null;
  if (remove) s.body.append(remove);
  s.foot.replaceChildren(save);
  openSheet(s);
}
