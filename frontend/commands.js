// Regroupement local des réglages avant admission par le serveur.
export function merge(pending, patch) {
  const next = { ...pending, ...patch };
  if ('color_temperature_k' in patch) { delete next.color_srgb; delete next.color; }
  if ('color_srgb' in patch || 'color' in patch) delete next.color_temperature_k;
  if (patch.brightness_pct > 0 && next.on === false && !('on' in patch)) delete next.on;
  if (patch.on === false) delete next.brightness_pct;
  return next;
}

/** Au-delà, une réponse normale serait arrivée : une demande plus récente n'attend pas davantage. */
const OVERTAKE_MS = 1000;

/**
 * Une demande à la fois par lampe ou par pièce, et la dernière valeur de chaque réglage en attente.
 * `send(corps, tour)` envoie ; `tour` porte l'identifiant de la demande (`key`), ceux des demandes doublées sans
 * réponse (`replaces`), et `stale()`, vrai une fois que la demande a elle-même été doublée.
 */
export function createOutbox(changed = () => {}, overtakeMs = OVERTAKE_MS) {
  const slots = new Map();
  /** Vrai dès qu'une demande plus récente attend et que celle en cours dure depuis `overtakeMs`. */
  const overdue = (slot, since) => new Promise((resolve) => {
    const check = () => {
      clearTimeout(slot.timer);
      if (!slot.pending) return;
      const left = since + overtakeMs - Date.now();
      if (left <= 0) resolve(true);
      else slot.timer = setTimeout(check, left);
    };
    slot.arrived = check;
    check();
  });
  return {
    has: (key) => slots.has(key),
    async send(key, patch, send) {
      const slot = slots.get(key);
      if (slot) {
        slot.pending = slot.pending ? merge(slot.pending, patch) : patch;
        slot.arrived();
        return;
      }
      const mine = { pending: null, arrived: () => {}, timer: undefined };
      const unanswered = new Set();
      slots.set(key, mine);
      changed();
      try {
        for (let next = patch; next;) {
          const turn = { key: crypto.randomUUID(), replaces: [...unanswered], stale: () => turn.over, over: false };
          const answer = Promise.resolve(send(next, turn));
          unanswered.add(turn.key);
          answer.catch(() => {}).finally(() => unanswered.delete(turn.key));
          turn.over = await Promise.race([answer.then(() => false), overdue(mine, Date.now())]);
          const newer = mine.pending;
          mine.pending = null;
          // Une panne n'efface pas une intention plus récente. Celle qui double une demande sans réponse reprend
          // aussi ce que l'autre n'a peut-être pas fait ; une extinction l'annule.
          next = turn.over && newer.on !== false ? merge(next, newer) : newer;
        }
      } finally {
        clearTimeout(mine.timer);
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
