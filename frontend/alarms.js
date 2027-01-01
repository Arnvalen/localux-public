// Réveils lumineux : liste, activation et éditeur. Le Pi les exécute seul, téléphone fermé.

import { css, kelvinToRgb } from './color.js';
import { curfewSection } from './curfews.js';
import { presenceSection } from './presence.js';
import { call, loadAlarms, state } from './state.js';
import {
  DAY_LETTERS, DAY_NAMES, attempt, chips, el, field, formatDay, formatDays, formatTime, icon, openSheet, segmented, sheet,
  slider, switchInput, toast,
} from './ui.js';

const DURATIONS = [10, 20, 30, 45, 60];

function nextText(alarm) {
  if (!alarm.enabled) return 'Désactivé';
  if (!alarm.next_start_ms) return 'Aucune occurrence prévue';
  const tz = state.status?.time_zone || undefined;
  return `Prochain : ${formatDay(alarm.next_end_ms, Date.now(), tz)} à ${formatTime(alarm.next_end_ms, tz)} · début ${formatTime(alarm.next_start_ms, tz)}`;
}

/** Dégradé du lever de soleil (aperçu de la carte et de l'éditeur). */
function sunriseGradient(alarm) {
  const end = css(kelvinToRgb(alarm.end_color_temperature_k || 4000));
  const start = alarm.sunrise_colors ? '#3a0d07, #b8321f 30%, #ff8a3d 60%' : `#1a1208, ${css(kelvinToRgb(2200))} 40%`;
  return `linear-gradient(90deg, ${start}, ${end})`;
}

function alarmCard(alarm) {
  const toggle = switchInput({
    checked: alarm.enabled, 'aria-label': `Activer ${alarm.name}`,
    onclick: (e) => e.stopPropagation(),
    onchange: async () => {
      const body = definitionOf(alarm);
      body.enabled = toggle.checked;
      if (!(await attempt(() => call(`/api/alarms/${alarm.id}`, { method: 'PUT', body })))) toggle.checked = !toggle.checked;
      await attempt(loadAlarms);
    },
  });
  const bar = el('span', { class: 'alarm-bar', 'aria-hidden': 'true' });
  bar.style.background = sunriseGradient(alarm);
  const lamps = alarm.devices.length;
  return el('article', { class: `alarm${alarm.enabled ? '' : ' off'}` },
    el('button', { type: 'button', class: 'alarm-open', 'aria-label': `Modifier ${alarm.name}`, onclick: () => openAlarmEditor(alarm) },
      el('span', { class: 'alarm-time' }, alarm.time),
      el('span', { class: 'alarm-name' }, alarm.name),
      el('span', { class: 'alarm-days' }, `${formatDays(alarm.days)} · ${alarm.duration_min} min · ${lamps} lampe${lamps > 1 ? 's' : ''}`),
      alarm.auto_off_min ? el('span', { class: 'alarm-days' }, `Extinction après ${alarm.auto_off_min} min à pleine lumière`) : null,
      el('span', { class: 'alarm-next' }, nextText(alarm)),
      bar),
    toggle);
}

/** Onglet Horaires : réveils, couvre-feux, extinction au départ. */
export function renderAlarmsView(root) {
  const unsynced = state.status && state.status.time_synchronized === false;
  root.replaceChildren(
    el('p', { class: 'notice warn', hidden: !unsynced }, icon('alarm'),
      "L'heure du Pi n'est pas synchronisée : réveils et couvre-feux attendent la synchronisation (accès Internet au démarrage)."),
    el('h2', { class: 'section-title' }, 'Réveils'),
    state.alarms.length
      ? el('div', { class: 'alarm-list' }, state.alarms.map(alarmCard))
      : el('p', { class: 'empty-hint' }, 'Aucun réveil. Le lever de soleil commence avant l’heure choisie et atteint sa pleine lumière à l’heure dite.'),
    el('button', { type: 'button', class: 'btn wide', onclick: () => openAlarmEditor(null) }, icon('plus'), 'Nouveau réveil'),
    ...curfewSection().filter(Boolean),
    ...presenceSection().filter(Boolean),
  );
}

function definitionOf(a) {
  return {
    name: a.name, enabled: a.enabled, time: a.time, days: a.days, duration_min: a.duration_min, devices: a.devices,
    start_brightness_pct: a.start_brightness_pct, end_brightness_pct: a.end_brightness_pct,
    end_color_temperature_k: a.end_color_temperature_k ?? null, sunrise_colors: a.sunrise_colors,
    auto_off_min: a.auto_off_min ?? null,
  };
}

/** Éditeur de réveil (`null` pour en créer un). */
export function openAlarmEditor(alarm) {
  const a = alarm ? definitionOf(alarm) : {
    name: 'Réveil', enabled: true, time: '07:00', days: [1, 2, 3, 4, 5], duration_min: 30,
    devices: [...state.devices.keys()], start_brightness_pct: 1, end_brightness_pct: 100,
    end_color_temperature_k: 4000, sunrise_colors: true,
    auto_off_min: null,
  };
  const s = sheet('alarm-sheet', { full: true });
  s.title.textContent = alarm ? 'Modifier le réveil' : 'Nouveau réveil';

  const time = el('input', { type: 'time', value: a.time, class: 'time-input', required: true, oninput: () => { a.time = time.value; } });
  const name = el('input', { type: 'text', value: a.name, maxLength: 40, oninput: () => { a.name = name.value; } });
  const days = chips(DAY_LETTERS.map((l, i) => [i + 1, l, DAY_NAMES[i]]), a.days, (v) => { a.days = v.sort(); daysNote.textContent = formatDays(a.days); });
  const daysNote = el('small', { class: 'hint' }, formatDays(a.days));
  const duration = segmented(DURATIONS.map((m) => [m, `${m} min`]), a.duration_min, (v) => { a.duration_min = v; }, 'Durée du lever de soleil');
  const autoOff = el('input', {
    id: 'alarm-auto-off', 'aria-describedby': 'alarm-auto-off-hint',
    type: 'number', min: 1, max: 180, step: 1, inputMode: 'numeric',
    value: a.auto_off_min ?? '', placeholder: 'Désactivé',
  });

  const lamps = el('div', { class: 'checklist' }, [...state.devices.values()].map((d) => {
    const box = el('input', {
      type: 'checkbox', checked: a.devices.includes(d.id),
      onchange: () => { a.devices = box.checked ? [...a.devices, d.id] : a.devices.filter((x) => x !== d.id); },
    });
    return el('label', { class: 'check' }, box, el('span', {}, d.name), el('small', {}, d.capabilities.color ? 'couleur' : 'blanc'));
  }));

  const bar = el('div', { class: 'alarm-bar big', 'aria-hidden': 'true' });
  const paint = () => { bar.style.background = sunriseGradient(a); };
  const endBri = slider({ min: 1, max: 100, value: a.end_brightness_pct, label: 'Luminosité finale', format: (v) => `${v} %`, oninput: (v) => { a.end_brightness_pct = v; } });
  const endK = slider({
    min: 2200, max: 6500, step: 100, value: a.end_color_temperature_k ?? 4000, cls: 'temp', label: 'Blanc final', format: (v) => `${v} K`,
    oninput: (v) => { a.end_color_temperature_k = v; paint(); },
  });
  const colors = switchInput({ checked: a.sunrise_colors, onchange: () => { a.sunrise_colors = colors.checked; paint(); } });
  paint();

  s.body.replaceChildren(
    el('div', { class: 'time-row' }, time, el('p', { class: 'hint' }, 'Heure de pleine lumière. Le lever de soleil commence avant.')),
    field('Nom', name),
    el('div', { class: 'field' }, el('span', { class: 'field-label' }, 'Jours', daysNote), days),
    el('div', { class: 'field' }, el('span', { class: 'field-label' }, 'Durée du lever de soleil'), duration),
    el('div', { class: 'field' },
      el('label', { class: 'field-label', for: autoOff.id }, 'Éteindre après le réveil (min)'),
      autoOff,
      el('small', { id: 'alarm-auto-off-hint', class: 'hint' }, 'Délai après la pleine lumière. Laissez vide pour garder les lampes allumées.')),
    el('div', { class: 'field' }, el('span', { class: 'field-label' }, 'Lampes'), lamps),
    endBri.row, endK.row,
    el('label', { class: 'field inline' }, el('span', { class: 'field-label' }, "Couleurs d'aube (ampoules couleur)"), colors),
    bar,
    el('p', { class: 'hint' }, 'Les ampoules blanches passent du blanc le plus chaud au blanc final. Sans réseau Internet, le Pi doit avoir synchronisé son heure pour déclencher un réveil.'),
  );

  const save = el('button', {
    type: 'button', class: 'btn primary',
    onclick: async () => {
      if (!/^\d{2}:\d{2}$/.test(a.time)) { toast('Heure invalide.'); return; }
      if (!a.devices.length) { toast('Choisissez au moins une lampe.'); return; }
      if (!autoOff.checkValidity()) { toast('Choisissez un délai entier de 1 à 180 minutes.'); return; }
      a.auto_off_min = autoOff.value === '' ? null : autoOff.valueAsNumber;
      const saved = await attempt(() => call(alarm ? `/api/alarms/${alarm.id}` : '/api/alarms', { method: alarm ? 'PUT' : 'POST', body: a }));
      if (saved) { s.dialog.close(); await attempt(loadAlarms); }
    },
  }, icon('check'), 'Enregistrer');
  const test = alarm ? el('button', {
    type: 'button', class: 'btn ghost',
    onclick: async () => {
      if (await attempt(() => call(`/api/alarms/${alarm.id}/test`, { method: 'POST' }))) toast('Lever de soleil accéléré : 30 secondes.');
    },
  }, icon('play'), 'Tester') : null;
  let armed = false;
  const remove = alarm ? el('button', {
    type: 'button', class: 'btn danger',
    onclick: async () => {
      if (!armed) {
        armed = true;
        remove.lastChild.textContent = 'Confirmer';
        setTimeout(() => { armed = false; remove.lastChild.textContent = 'Supprimer'; }, 3000);
        return;
      }
      if (await attempt(() => call(`/api/alarms/${alarm.id}`, { method: 'DELETE' })) !== undefined) {
        s.dialog.close();
        await attempt(loadAlarms);
      }
    },
  }, icon('trash'), el('span', {}, 'Supprimer')) : null;
  if (remove) s.body.append(remove);
  s.foot.replaceChildren(test, save);
  openSheet(s);
}
