// Regroupement local des réglages avant admission par le serveur.
export function merge(pending, patch) {
  const next = { ...pending, ...patch };
  if ('color_temperature_k' in patch) { delete next.color_srgb; delete next.color; }
  if ('color_srgb' in patch || 'color' in patch) delete next.color_temperature_k;
  if (patch.brightness_pct > 0 && next.on === false && !('on' in patch)) delete next.on;
  if (patch.on === false) delete next.brightness_pct;
  return next;
}

export function createOutbox(changed = () => {}) {
  const slots = new Map();
  return {
    has: (key) => slots.has(key),
    async send(key, patch, send) {
      const slot = slots.get(key);
      if (slot) {
        slot.pending = slot.pending ? merge(slot.pending, patch) : patch;
        return;
      }
      const mine = { pending: null };
      slots.set(key, mine);
      changed();
      try {
        for (let next = patch; next; next = mine.pending, mine.pending = null) {
          // Une panne courante n'efface pas une intention plus récente, notamment une extinction.
          if (!(await send(next)) && !mine.pending) break;
        }
      } finally {
        slots.delete(key);
        changed();
      }
    },
  };
}

/**
 * Suite donnée à la dernière demande manuelle d'une lampe (« Envoi… », « Commande non aboutie »…). Un résultat ne
 * s'affiche que `shownMs`, et disparaît dès que l'état de la lampe change (scène, réveil, relecture) : l'état réel
 * reprend alors sa place. `changed` redemande l'affichage à l'échéance.
 */
export function createDeliveryNotes(changed = () => {}, shownMs = 60_000) {
  const seen = new Map();
  return {
    of(device) {
      const { id, phase, state_read: read } = device.delivery ?? {};
      if (['queued', 'sending', 'retrying'].includes(phase)) return 'Envoi…';
      const note = phase === 'acknowledged' && !read ? 'État à confirmer'
        : ['failed', 'expired'].includes(phase) ? 'Commande non aboutie' : null;
      if (!note) return null;
      const key = `${id}:${phase}`;
      const state = JSON.stringify(device.state);
      let mine = seen.get(device.id);
      if (mine?.key !== key) {
        mine = { key, state, over: false };
        seen.set(device.id, mine);
        const shown = mine;
        setTimeout(() => { shown.over = true; changed(); }, shownMs);
      }
      if (mine.state !== state) mine.over = true;
      return mine.over ? null : note;
    },
  };
}
