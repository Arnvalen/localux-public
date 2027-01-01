// Transport côté téléphone : aucune dépendance ni ampoule nécessaires.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createDeliveryNotes, createOutbox, merge } from '../frontend/commands.js';
import { call, readEvents } from '../frontend/state.js';

const deferred = () => { let resolve; const promise = new Promise((r) => { resolve = r; }); return { promise, resolve }; };

test('les curseurs regroupent leurs dernières valeurs sans envois simultanés', async () => {
  const box = createOutbox(); const hold = deferred(); const sent = [];
  const send = async (patch) => { sent.push(patch); if (sent.length === 1) await hold.promise; return true; };
  const first = box.send('e14', { brightness_pct: 10 }, send);
  await box.send('e14', { brightness_pct: 20 }, send);
  await box.send('e14', { brightness_pct: 80 }, send);
  await box.send('e14', { color_temperature_k: 2700 }, send);
  assert.equal(sent.length, 1);
  hold.resolve(); await first;
  assert.deepEqual(sent, [{ brightness_pct: 10 }, { brightness_pct: 80, color_temperature_k: 2700 }]);
  assert.equal(box.has('e14'), false);
});

test('une extinction en attente survit à l’échec du réglage précédent', async () => {
  const box = createOutbox(); const hold = deferred(); const sent = [];
  const send = async (patch) => { sent.push(patch); if (sent.length === 1) { await hold.promise; return false; } return true; };
  const first = box.send('e14', { brightness_pct: 20 }, send);
  await box.send('e14', { on: false }, send);
  hold.resolve(); await first;
  assert.deepEqual(sent, [{ brightness_pct: 20 }, { on: false }]);
});

test('une extinction double un réglage resté sans réponse, et le désigne', async () => {
  const box = createOutbox(() => {}, 40); const silent = deferred(); const sent = [];
  const send = async (body, turn) => { sent.push({ body, turn, at: Date.now() }); if (sent.length === 1) await silent.promise; return true; };
  const asked = Date.now();
  const first = box.send('e14', { brightness_pct: 20 }, send);
  await box.send('e14', { on: false }, send);
  assert.equal(sent.length, 1, 'une réponse normale a le temps d’arriver');
  await first;
  assert.deepEqual(sent.map((s) => s.body), [{ brightness_pct: 20 }, { on: false }]);
  assert.ok(sent[1].at - asked >= 38, 'pas avant le délai');
  assert.deepEqual(sent[1].turn.replaces, [sent[0].turn.key]);
  assert.notEqual(sent[1].turn.key, sent[0].turn.key);
  assert.deepEqual([sent[0].turn.stale(), sent[1].turn.stale()], [true, false], 'une réponse tardive est ignorée');
  silent.resolve();
});

test('un réglage qui en double un autre reprend ce qu’il n’a peut-être pas fait', async () => {
  const box = createOutbox(() => {}, 20); const silent = deferred(); const sent = [];
  const send = async (body, turn) => { sent.push({ body, turn }); if (sent.length < 3) await silent.promise; return true; };
  const first = box.send('e14', { brightness_pct: 20 }, send);
  await box.send('e14', { color_temperature_k: 2700 }, send);
  await new Promise((r) => setTimeout(r, 40));
  await box.send('e14', { brightness_pct: 60 }, send);
  await first;
  assert.deepEqual(sent.map((s) => s.body), [
    { brightness_pct: 20 },
    { brightness_pct: 20, color_temperature_k: 2700 },
    { brightness_pct: 60, color_temperature_k: 2700 },
  ]);
  assert.deepEqual(sent[2].turn.replaces, [sent[0].turn.key, sent[1].turn.key]);
  silent.resolve();
});

test('sans demande plus récente, rien n’est doublé', async () => {
  const box = createOutbox(() => {}, 10); const hold = deferred(); const turns = [];
  const first = box.send('e14', { on: true }, async (_body, turn) => { turns.push(turn); await hold.promise; return true; });
  await new Promise((r) => setTimeout(r, 40));
  hold.resolve(); await first;
  assert.equal(turns.length, 1); assert.equal(turns[0].stale(), false); assert.deepEqual(turns[0].replaces, []);
});

test('la fusion conserve les intentions exclusives de couleur et de marche', () => {
  assert.deepEqual(merge({ color_srgb: [255, 0, 0] }, { color_temperature_k: 2700 }), { color_temperature_k: 2700 });
  assert.deepEqual(merge({ brightness_pct: 70 }, { on: false }), { on: false });
  assert.deepEqual(merge({ on: false }, { brightness_pct: 50 }), { brightness_pct: 50 });
});

test('une réponse perdue réutilise le même identifiant de commande', async (t) => {
  const keys = [];
  t.mock.method(globalThis, 'fetch', async (_url, options) => {
    keys.push(options.headers['Idempotency-Key']);
    if (keys.length === 1) throw new TypeError('réponse perdue');
    return Response.json({ state: { on: true } });
  });
  const result = await call('/api/devices/e14/state', { method: 'PUT', body: { on: true } });
  assert.equal(result.state.on, true);
  assert.equal(keys.length, 2); assert.ok(keys[0]); assert.equal(keys[0], keys[1]);
});

test('une file pleine est réessayée une seule fois avec le même identifiant', async (t) => {
  const keys = [];
  t.mock.method(globalThis, 'fetch', async (_url, options) => {
    keys.push(options.headers['Idempotency-Key']);
    return keys.length === 1 ? Response.json({ error: 'queue_full' }, { status: 503 }) : Response.json({ updated: [] });
  });
  await call('/api/rooms/1/state', { method: 'PUT', body: { on: false } });
  assert.equal(keys.length, 2); assert.equal(keys[0], keys[1]);
});

test('une réponse tronquée ne devient pas un état nul accepté', async (t) => {
  const keys = [];
  t.mock.method(globalThis, 'fetch', async (_url, options) => {
    keys.push(options.headers['Idempotency-Key']);
    return keys.length === 1 ? new Response('{"state":') : Response.json({ state: { on: false } });
  });
  assert.deepEqual(await call('/api/devices/e14/state', { method: 'PUT', body: { on: false } }), { state: { on: false } });
  assert.equal(keys[0], keys[1]);
});

test('une erreur définitive reste visible et ne provoque pas de nouvel envoi', async (t) => {
  let requests = 0;
  t.mock.method(globalThis, 'fetch', async () => { requests++; return Response.json({ error: 'rejected', message: 'refus' }, { status: 422 }); });
  await assert.rejects(call('/api/devices/e14/state', { method: 'PUT', body: { on: true } }), (e) => e.code === 'rejected');
  assert.equal(requests, 1);
});

/** Flux simulé : un signe de vie toutes les `everyMs`, `count` fois, puis silence ou fin. */
function eventStream(everyMs, count, then) {
  return async (_url, { signal }) => new Response(new ReadableStream({
    start(controller) {
      signal.addEventListener('abort', () => { clearInterval(timer); try { controller.error(signal.reason); } catch { /* déjà fini */ } });
      let n = 0;
      const timer = setInterval(() => {
        controller.enqueue(new TextEncoder().encode(':\n\n'));
        if (++n === count) { clearInterval(timer); if (then === 'fin') controller.close(); }
      }, everyMs);
    },
  }));
}

test('le direct dure tant que le service parle, au-delà du délai de silence', async (t) => {
  t.mock.method(globalThis, 'fetch', eventStream(40, 15, 'fin'));
  let opened = 0; let received = 0;
  await readEvents(async () => { opened++; }, () => { received++; }, 200);
  assert.equal(opened, 1); assert.equal(received, 15);
});

test('un direct devenu muet est coupé', async (t) => {
  t.mock.method(globalThis, 'fetch', eventStream(20, 2, 'silence'));
  let received = 0;
  await assert.rejects(readEvents(async () => {}, () => { received++; }, 150), { name: 'AbortError' });
  assert.equal(received, 2);
});

test('« Commande non aboutie » laisse la place à l’état réel', async () => {
  let repaint = 0;
  const notes = createDeliveryNotes(() => { repaint++; }, 50);
  const lamp = (id, phase, on, read = false) => ({ id: 'e14', state: { on }, delivery: { id, phase, state_read: read } });
  assert.equal(notes.of({ id: 'e14', state: { on: true } }), null);
  assert.equal(notes.of(lamp(1, 'sending', false)), 'Envoi…');
  assert.equal(notes.of(lamp(1, 'failed', false)), 'Commande non aboutie');
  assert.equal(notes.of(lamp(1, 'failed', true)), null, 'une scène a changé la lampe');
  assert.equal(notes.of(lamp(1, 'failed', false)), null, 'le message ne revient pas');
  assert.equal(notes.of(lamp(2, 'acknowledged', false)), 'État à confirmer');
  await new Promise((r) => setTimeout(r, 90));
  assert.equal(notes.of(lamp(2, 'acknowledged', false)), null, 'délai écoulé');
  assert.equal(repaint, 2);
  assert.equal(notes.of(lamp(3, 'acknowledged', false, true)), null);
});
