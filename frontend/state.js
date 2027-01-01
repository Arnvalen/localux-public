// État partagé de l'interface, appels à l'API et jeton d'accès.

const TOKEN_KEY = 'localux.token';

export const state = {
  /** @type {Map<string, any>} */
  devices: new Map(),
  /** Boutons et capteurs. @type {Map<string, any>} */
  accessories: new Map(),
  rooms: [],
  scenes: [],
  alarms: [],
  curfews: [],
  /** Extinction au départ : réglage et présence du téléphone. */
  presence: null,
  runs: [],
  status: null,
};

const listeners = new Set();

/** Abonnement aux changements : `fn(topic, detail)`. */
export function subscribe(fn) {
  listeners.add(fn);
}

export function emit(topic, detail) {
  for (const fn of listeners) {
    try { fn(topic, detail); } catch (e) { console.error(e); }
  }
}

export function getToken() {
  try { return localStorage.getItem(TOKEN_KEY); } catch { return null; }
}
function setToken(value) {
  try { localStorage.setItem(TOKEN_KEY, value); } catch { /* stockage indisponible : le jeton sera redemandé */ }
}
export function forgetToken() {
  try { localStorage.removeItem(TOKEN_KEY); } catch { /* rien à oublier */ }
}

let tokenPrompt = null;

/** Une seule demande de jeton à la fois, même si plusieurs appels reçoivent un 401. */
function askToken() {
  if (tokenPrompt) return tokenPrompt;
  const dialog = document.getElementById('token-dialog');
  const input = document.getElementById('token-input');
  tokenPrompt = new Promise((resolve) => {
    dialog.addEventListener('close', () => {
      setToken(input.value.trim());
      input.value = '';
      tokenPrompt = null;
      resolve();
    }, { once: true });
    if (!dialog.open) dialog.showModal();
  });
  return tokenPrompt;
}

export class ApiError extends Error {
  constructor(status, code, message) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

/** Requête brute, coupée après 40 s, corps compris, sauf si `signal` fixe une autre limite. */
export async function api(path, { method = 'GET', body, headers = {}, signal } = {}) {
  const h = { ...headers };
  const token = getToken();
  if (token) h.Authorization = `Bearer ${token}`;
  if (body !== undefined) h['Content-Type'] = 'application/json';
  const response = await fetch(path, { method, headers: h, body: body === undefined ? undefined : JSON.stringify(body), signal: signal ?? AbortSignal.timeout(40_000) });
  if (response.status === 401) {
    await askToken();
    return api(path, { method, body, headers: h, signal });
  }
  return response;
}

/**
 * Flux d'événements : `onOpen` une fois connecté, puis `onText` à chaque morceau reçu. Le flux dure tant que
 * le service parle : il envoie un signe de vie toutes les 15 s, et `idleMs` de silence valent une coupure.
 */
export async function readEvents(onOpen, onText, idleMs = 40_000) {
  const abort = new AbortController();
  let timer;
  const alive = () => { clearTimeout(timer); timer = setTimeout(() => abort.abort(), idleMs); };
  try {
    alive();
    const response = await api('/api/events', { headers: { Accept: 'text/event-stream' }, signal: abort.signal });
    if (!response.ok || !response.body) throw new Error(`HTTP ${response.status}`);
    clearTimeout(timer);
    await onOpen();
    const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
    for (;;) {
      alive();
      const { value, done } = await reader.read();
      if (done) return;
      onText(value);
    }
  } finally {
    clearTimeout(timer);
    abort.abort();
  }
}

/** Requête JSON : renvoie le corps, ou lève une ApiError au message lisible. */
export async function call(path, options) {
  const stateWrite = options?.method === 'PUT' && /^\/api\/(devices\/[^/]+|rooms\/[^/]+)\/state$/.test(path);
  const request = stateWrite ? { ...options, headers: { 'Idempotency-Key': crypto.randomUUID(), ...options.headers } } : options;
  const attempts = stateWrite ? 2 : 1;
  for (let attempt = 0; attempt < attempts; attempt++) {
    let response;
    let data;
    try {
      response = await api(path, request);
      if (response.status === 204) return null;
      data = await response.json();
    } catch {
      if (attempt + 1 < attempts) {
        await new Promise((resolve) => setTimeout(resolve, 500));
        continue;
      }
      throw new ApiError(0, 'network', stateWrite ? 'Commande non confirmée. Vérifie l’état de la lampe avant de réessayer.' : 'Service injoignable');
    }
    if (response.status === 503 && data?.error === 'queue_full' && attempt + 1 < attempts) {
      await new Promise((resolve) => setTimeout(resolve, 1000));
      continue;
    }
    if (!response.ok) throw new ApiError(response.status, data?.error ?? 'http', data?.message ?? `Erreur ${response.status}`);
    return data;
  }
}

export function setDevice(device) {
  state.devices.set(device.id, device);
  emit('device', device);
}

export async function loadDevices() {
  const list = await call('/api/devices');
  state.devices = new Map(list.map((d) => [d.id, d]));
  emit('devices');
}

/** Nouvel état d'un accessoire reçu en direct : ses actions, absentes du message, sont gardées. */
export function setAccessory(accessory) {
  const known = state.accessories.get(accessory.id);
  if (!known) {
    // Tout juste appairé : il figurait jusque-là parmi les lampes, le temps d'être reconnu.
    Promise.all([loadAccessories(), loadDevices()]).catch(() => { /* la prochaine reconnexion recharge tout */ });
    return;
  }
  const next = { ...accessory, actions: known.actions };
  state.accessories.set(accessory.id, next);
  emit('accessory', next);
}

export async function loadAccessories() {
  const list = await call('/api/accessories');
  state.accessories = new Map(list.map((a) => [a.id, a]));
  emit('accessories');
}

export async function loadRooms() {
  state.rooms = await call('/api/rooms');
  emit('rooms');
}

export async function loadScenes() {
  state.scenes = await call('/api/scenes');
  emit('scenes');
}

export async function loadAlarms() {
  state.alarms = await call('/api/alarms');
  emit('alarms');
}

export async function loadCurfews() {
  state.curfews = await call('/api/curfews');
  emit('curfews');
}

export async function loadPresence() {
  state.presence = await call('/api/presence');
  emit('presence');
}

export async function loadStatus() {
  state.status = await call('/api/status');
  emit('status');
}

export async function loadAll() {
  await Promise.all([loadDevices(), loadAccessories(), loadRooms(), loadScenes(), loadAlarms(), loadCurfews(), loadPresence(), loadStatus()]);
}

/** Pièce d'un appareil, s'il en a une. */
export function roomOf(deviceId) {
  return state.rooms.find((r) => r.devices.includes(deviceId)) || null;
}

/** Appareils, dans l'ordre des pièces puis ceux sans pièce. */
export function orderedDevices() {
  const seen = new Set();
  const out = [];
  for (const room of state.rooms) {
    for (const id of room.devices) {
      const d = state.devices.get(id);
      if (d && !seen.has(id)) { seen.add(id); out.push(d); }
    }
  }
  for (const d of state.devices.values()) if (!seen.has(d.id)) out.push(d);
  return out;
}
