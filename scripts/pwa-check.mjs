// Contrôles de la PWA servie par un Localux réel, dans Edge ou Chrome (profil jetable) : jeton, commandes, pièces, boutons, capteurs,
// scènes, réveils, couvre-feux, extinction au départ, raccourcis de l'icône, direct, installabilité, hors ligne. Ce que le script crée (préfixe « Contrôle ») est
// supprimé à la fin.
// Ne modifie pas le magasin de certificats de Windows ; ne vaut pas test sur Android (voir docs/DEPLOY.md).
//
//   $env:LOCALUX_TOKEN = '<jeton>'     # jamais affiché par ce script
//   node scripts/pwa-check.mjs <dossier-temporaire> https://<ip-du-pi>:8443/ <ca.crt>
//   node scripts/pwa-check.mjs <dossier-temporaire> https://localux.<tailnet>.ts.net/    # accès à distance
//
// LOCALUX_EDGE : autre navigateur Chromium (chrome.exe, par exemple). LOCALUX_VISIBLE=1 : fenêtre visible.
//
// <ca.crt> se télécharge sur http://<ip-du-pi>:8080/ca.crt. Sans <ca.crt>, le certificat doit être reconnu par
// le système (cas de `tailscale serve`). Il faut une lampe couleur et une lampe blanche : les simulées (sim-e14,
// sim-e27) ou les vraies (backend matter, choisies d'après leurs capacités). La coupure simulée n'est testée
// qu'avec le backend simulé.
import { spawn, spawnSync } from 'node:child_process';
import { readFileSync, rmSync } from 'node:fs';
import { createHash, X509Certificate } from 'node:crypto';
import tls from 'node:tls';
import { isIP } from 'node:net';
import { basename, join } from 'node:path';

const [, , outDir, url, caPath] = process.argv;
const token = process.env.LOCALUX_TOKEN;
if (!token) throw new Error('LOCALUX_TOKEN manquant');

// Le serveur n'envoie que son certificat feuille. Node le vérifie réellement contre la CA du Pi (échec = arrêt),
// puis seule l'empreinte de cette clé publique est exemptée d'erreur de certificat dans le profil jetable d'Edge.
// Sans CA donnée, Node le vérifie contre les autorités reconnues, et Edge n'exempte rien.
const { hostname, port: tlsPort } = new URL(url);
const leafDer = await new Promise((resolve, reject) => {
  // SNI explicite : sans lui, « tailscale serve » ne sait pas quel certificat présenter (alerte TLS 80).
  const options = { host: hostname, port: Number(tlsPort || 443), rejectUnauthorized: true };
  if (!isIP(hostname)) options.servername = hostname;
  if (caPath) options.ca = readFileSync(caPath);
  const socket = tls.connect(options, () => {
    const raw = socket.getPeerCertificate(true).raw;
    socket.end();
    resolve(raw);
  });
  socket.on('error', reject);
});
console.log(caPath
  ? 'INFO  certificat du serveur vérifié par Node contre la CA du Pi (chaîne, nom, validité)'
  : 'INFO  certificat du serveur vérifié par Node contre les autorités reconnues (chaîne, nom, validité)');
const spki = createHash('sha256').update(new X509Certificate(leafDer).publicKey.export({ type: 'spki', format: 'der' })).digest('base64');

const edge = process.env.LOCALUX_EDGE ?? 'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe';
const port = 9341;
const profile = join(outDir, 'edge-pi-profile');
const exemption = caPath ? [`--ignore-certificate-errors-spki-list=${spki}`] : [];
const display = process.env.LOCALUX_VISIBLE === '1' ? ['--no-first-run', '--no-default-browser-check', '--window-size=480,1000'] : ['--headless=new', '--disable-gpu'];
const proc = spawn(edge, [...display, `--remote-debugging-port=${port}`,
  `--user-data-dir=${profile}`, ...exemption, 'about:blank'], { stdio: 'ignore' });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitJson(path) {
  for (let i = 0; i < 50; i++) {
    try { return await (await fetch(`http://127.0.0.1:${port}${path}`, { method: path.startsWith('/json/new') ? 'PUT' : 'GET' })).json(); } catch { await sleep(200); }
  }
  throw new Error('le navigateur ne répond pas');
}
let failures = 0;
const check = (label, ok, detail = '') => { console.log(`${ok ? 'PASS' : 'FAIL'}  ${label}${detail ? ' — ' + detail : ''}`); if (!ok) failures++; };

try {
  const target = await waitJson('/json/new?about:blank');
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((r) => ws.addEventListener('open', r, { once: true }));
  let id = 0; const pending = new Map();
  ws.addEventListener('message', (e) => { const m = JSON.parse(e.data); if (m.id && pending.has(m.id)) { pending.get(m.id)(m); pending.delete(m.id); } });
  const send = (method, params = {}) => new Promise((resolve) => { const n = ++id; pending.set(n, resolve); ws.send(JSON.stringify({ id: n, method, params })); });
  const evalJs = async (expression) => (await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true })).result.result?.value;
  // Appel d'API depuis la page, avec le jeton que l'interface a elle-même enregistré.
  const api = (path, init = {}) => evalJs(`(async () => {
    const t = localStorage.getItem('localux.token');
    const r = await fetch(${JSON.stringify(path)}, { ...${JSON.stringify(init)}, headers: { 'Content-Type': 'application/json', Authorization: 'Bearer ' + t } });
    return { status: r.status, body: r.status === 204 ? null : await r.json() };
  })()`);

  await send('Page.enable');
  await send('Network.enable');
  await send('Emulation.setDeviceMetricsOverride', { width: 412, height: 915, deviceScaleFactor: 2, mobile: true });
  await send('Page.navigate', { url });
  await sleep(3500);

  // 1. Premier lancement : pas de jeton, l'interface doit le demander.
  const secure = await evalJs('window.isSecureContext');
  check('contexte sécurisé (HTTPS accepté par le navigateur)', secure === true);
  check("première ouverture : l'interface demande le jeton", (await evalJs(`document.getElementById('token-dialog').open`)) === true);

  // 2. Saisie du jeton dans le formulaire, comme sur le téléphone.
  await evalJs(`(() => { const i = document.getElementById('token-input'); i.value = ${JSON.stringify(token)}; i.form.requestSubmit(); })()`);
  await sleep(3000);
  check('le jeton accepté ferme la boîte de dialogue', (await evalJs(`document.getElementById('token-dialog').open`)) === false);
  const conn = await evalJs(`document.getElementById('conn').textContent`);
  check('indicateur « En direct » (flux SSE ouvert avec le jeton)', conn === 'En direct', `indicateur=${conn}`);
  const cards = await evalJs(`document.querySelectorAll('[data-id]').length`);
  check('deux appareils affichés', cards === 2, `${cards} cartes`);
  check('aucun défilement horizontal à 412 px', (await evalJs('document.documentElement.scrollWidth <= window.innerWidth')) === true);
  // Lampes du contrôle : couleur (E14) et blanche (E27), d'après leurs capacités.
  const backend = (await api('/api/status')).body.backend;
  const devices = (await api('/api/devices')).body;
  const E14 = devices.find((x) => x.capabilities.color)?.id;
  const E27 = devices.find((x) => !x.capabilities.color && x.capabilities.color_temperature)?.id;
  console.log(`INFO  backend ${backend} : lampe couleur ${E14}, lampe blanche ${E27}`);
  if (!E14 || !E27) throw new Error('il faut une lampe couleur et une lampe blanche');

  // 3. Commandes depuis l'interface.
  await api(`/api/devices/${E27}/state`, { method: 'PUT', body: '{"on":false}' });
  await api(`/api/devices/${E14}/state`, { method: 'PUT', body: '{"on":false}' });
  await sleep(500);
  await evalJs(`document.getElementById('${E27}-power').click()`);
  await sleep(800);
  let d = await api(`/api/devices/${E27}`);
  check("clic sur l'interrupteur allume l'E27 (côté service sur le Pi)", d.body.state.on === true);
  await evalJs(`(() => { const s = document.getElementById('${E27}-brightness'); s.value = 25; s.dispatchEvent(new Event('input', { bubbles: true })); })()`);
  // Le curseur attend la fin de la commande précédente (une requête à la fois par lampe), et chaque commande
  // est journalisée durablement avant l'envoi : la valeur est relue jusqu'à 4 s.
  for (let i = 0; i < 20; i++) {
    await sleep(200);
    d = await api(`/api/devices/${E27}`);
    if (d.body.state.brightness_pct === 25) break;
  }
  check('le curseur règle la luminosité à 25 %', d.body.state.brightness_pct === 25, `reçu ${d.body.state.brightness_pct}`);
  // Feuille de réglage d'une lampe : blanc pour l'E27, roue des couleurs seulement pour l'E14.
  await evalJs(`document.querySelector('[data-id="${E27}"] .lamp-open').click()`);
  await sleep(500);
  await evalJs(`(() => { const s = document.getElementById('detail-temperature'); s.value = 3500; s.dispatchEvent(new Event('input', { bubbles: true })); })()`);
  // Une vraie lampe applique le blanc en fondu et relit des mireds (3500 K = 286 mireds, relus 3497 K).
  for (let i = 0; i < 20; i++) {
    await sleep(200);
    d = await api(`/api/devices/${E27}`);
    if (Math.abs(d.body.state.color_temperature_k - 3500) <= 20) break;
  }
  check('la feuille de la lampe règle le blanc à 3500 K', Math.abs(d.body.state.color_temperature_k - 3500) <= 20, `reçu ${d.body.state.color_temperature_k}`);
  const e27Color = await evalJs(`!!document.getElementById('detail-color')`);
  await evalJs(`document.getElementById('lamp-sheet').close()`);
  await evalJs(`document.querySelector('[data-id="${E14}"] .lamp-open').click()`);
  await sleep(500);
  const e14Color = await evalJs(`!!document.getElementById('detail-color') && !!document.querySelector('#lamp-sheet .wheel')`);
  await evalJs(`document.getElementById('lamp-sheet').close()`);
  check("roue des couleurs absente pour l'E27 blanche, présente pour l'E14", e27Color === false && e14Color === true);

  // 4. Direct : coupure et reconnexion simulées (backend simulé seulement), changement fait par un autre client.
  if (backend === 'sim') {
  await api(`/api/sim/devices/${E27}/availability`, { method: 'PUT', body: '{"availability":"disconnected"}' });
  await sleep(1000);
  let ui = JSON.parse(await evalJs(`JSON.stringify({ badge: document.querySelector('[data-id="${E27}"] .badge').textContent, disabled: document.getElementById('${E27}-power').disabled })`));
  check('la coupure s’affiche en direct (« Déconnecté ») et désactive les commandes', ui.badge === 'Déconnecté' && ui.disabled === true, ui.badge);
  await api(`/api/sim/devices/${E27}/availability`, { method: 'PUT', body: '{"availability":"connected"}' });
  await sleep(1000);
  ui = JSON.parse(await evalJs(`JSON.stringify({ badge: document.querySelector('[data-id="${E27}"] .badge').textContent, disabled: document.getElementById('${E27}-power').disabled })`));
  check('la reconnexion réactive les commandes', ui.badge === 'Connecté' && ui.disabled === false, ui.badge);
  } else {
    console.log('INFO  coupure simulée : sans objet avec le backend réel');
  }
  await api(`/api/devices/${E14}/state`, { method: 'PUT', body: '{"on":true}' });
  await sleep(800);
  check('un changement fait par un autre client est reflété en direct', (await evalJs(`document.getElementById('${E14}-power').checked`)) === true);

  // 5. Pièces, scènes et réveils, depuis l'interface.
  const clickText = (selector, text) => evalJs(`(() => { const b = [...document.querySelectorAll(${JSON.stringify(selector)})].find((x) => x.textContent.includes(${JSON.stringify(text)})); if (b) b.click(); return !!b; })()`);
  const inRoom = (code) => `(() => { const r = [...document.querySelectorAll('.room')].find((x) => x.querySelector('h2')?.textContent === 'Contrôle salon'); ${code} })()`;
  await evalJs(`document.getElementById('open-settings').click()`);
  await sleep(500);
  await clickText('#settings-sheet button', 'Nouvelle pièce');
  await sleep(400);
  await evalJs(`(() => { const s = document.getElementById('room-sheet'); s.querySelector('input[type=text]').value = 'Contrôle salon'; s.querySelectorAll('input[type=checkbox]').forEach((c) => { if (!c.checked) c.click(); }); })()`);
  await clickText('#room-sheet button', 'Enregistrer');
  await sleep(1200);
  await evalJs(`document.getElementById('settings-sheet').close()`);
  // Base en `synchronous = FULL` : l'enregistrement peut prendre plus d'une seconde, la pièce est attendue 4 s.
  let room = -1;
  for (let i = 0; i < 20 && room !== 2; i++) {
    await sleep(200);
    room = await evalJs(inRoom(`return r ? r.querySelectorAll('[data-id]').length : -1;`));
  }
  check('une pièce créée dans les réglages regroupe les deux lampes', room === 2, `${room} lampe(s)`);
  await api(`/api/devices/${E27}/state`, { method: 'PUT', body: '{"on":false}' });
  await api(`/api/devices/${E14}/state`, { method: 'PUT', body: '{"on":false}' });
  await sleep(500);
  await evalJs(inRoom(`r.querySelector('.room-head .switch').click();`));
  await sleep(1000);
  const both = (await api('/api/devices')).body.every((x) => x.state.on);
  check("l'interrupteur de la pièce allume les deux lampes", both === true);

  // Teinte et couleur de toute la pièce : blanc pour les deux lampes, couleur pour la seule E14.
  const lampStates = async () => [(await api(`/api/devices/${E14}`)).body.state, (await api(`/api/devices/${E27}`)).body.state];
  const waitLamps = async (ok) => {
    let states = await lampStates();
    for (let i = 0; i < 20 && !ok(...states); i++) { await sleep(200); states = await lampStates(); }
    return states;
  };
  await evalJs(inRoom(`r.querySelector('.room-tint').click();`));
  await sleep(500);
  await evalJs(`(() => { const s = document.getElementById('detail-temperature'); s.value = 3000; s.dispatchEvent(new Event('input', { bubbles: true })); })()`);
  const near = (x, k) => x.color_mode === 'color_temperature' && Math.abs(x.color_temperature_k - k) <= 20;
  let [tintA, tintB] = await waitLamps((a, b) => near(a, 3000) && near(b, 3000));
  check('la teinte de la pièce règle les deux lampes à 3000 K', near(tintA, 3000) && near(tintB, 3000), `${tintA.color_temperature_k} et ${tintB.color_temperature_k} K`);
  await clickText('#lamp-sheet .segmented button', 'Couleur');
  await evalJs(`document.querySelector('#detail-color .chip.dot').click()`);
  [tintA, tintB] = await waitLamps((a) => a.color_mode === 'color');
  const plainNote = await evalJs(`document.querySelector('#detail-color .hint')?.textContent ?? ''`);
  check('la couleur de la pièce colore l’E14, laisse l’E27 blanche et le dit',
    tintA.color_mode === 'color' && near(tintB, 3000) && plainNote.startsWith('Sans couleur'), plainNote);
  await evalJs(`document.getElementById('lamp-sheet').close()`);

  // Boutons et capteurs : l'adaptateur simulé seulement, un vrai bouton ne peut pas être pressé d'ici.
  if (backend === 'sim') {
    const salon = (await api('/api/rooms')).body.find((x) => x.name === 'Contrôle salon').id;
    const press = (button, kind) => api('/api/sim/accessories/sim-bilresa/press', { method: 'POST', body: JSON.stringify({ button, press: kind }) });
    const readings = (co2) => api('/api/sim/accessories/sim-alpstuga', { method: 'PUT', body: JSON.stringify({ readings: { co2_ppm: co2, pm25_ugm3: 4, temperature_c: 21.5, humidity_pct: 45 } }) });
    const openAccessory = async (index) => {
      await evalJs(`document.getElementById('open-settings').click()`);
      await sleep(400);
      await evalJs(`(() => { const s = document.getElementById('settings-sheet'); const rows = [...s.querySelectorAll('.list-row')].filter((x) => /Télécommande|Capteur d/.test(x.textContent)); rows[${index}].querySelector('.icon-btn').click(); })()`);
      await sleep(400);
    };
    await openAccessory(1);
    const choices = await evalJs(`document.querySelectorAll('#button-sheet select').length`);
    await evalJs(`(() => { document.querySelector('#button-sheet [data-press="1:short"] select').value = 'off:${salon}'; })()`);
    await clickText('#button-sheet button', 'Enregistrer');
    await sleep(800);
    await press(1, 'short');
    const [offA, offB] = await waitLamps((a, b) => !a.on && !b.on);
    check('un appui sur le bouton éteint la pièce choisie', choices === 6 && !offA.on && !offB.on, `${choices} réglages, allumées ${offA.on}, ${offB.on}`);
    await evalJs(`document.getElementById('settings-sheet').close()`);
    await openAccessory(1);
    const kept = await evalJs(`document.querySelector('#button-sheet [data-press="1:short"] select').value`);
    await press(2, 'long');
    await sleep(500);
    const seen = await evalJs(`document.querySelector('#button-sheet .press-row.seen')?.dataset.press`);
    check('l’action est relue, et un appui éclaire sa ligne dans la feuille', kept === `off:${salon}` && seen === '2:long', `${kept}, ${seen}`);
    await evalJs(`document.getElementById('button-sheet').close(); document.getElementById('settings-sheet').close()`);

    // Appareil tout juste reconnu comme capteur : d'abord affiché comme une lampe, il change de liste.
    await evalJs(`(() => { const s = window.localux.state; s.accessories.delete('sim-alpstuga'); s.devices.set('fantome', { ...s.devices.get('${E27}'), id: 'fantome', name: 'Fantôme' }); })()`);
    await readings(1600);
    await sleep(800);
    const moved = JSON.parse(await evalJs(`JSON.stringify([window.localux.state.devices.has('fantome'), !!document.querySelector('.air'), document.querySelectorAll('[data-id]').length])`));
    check('un capteur tout juste reconnu quitte la liste des lampes', moved[0] === false && moved[1] === true && moved[2] === 2, JSON.stringify(moved));
    await readings(1650);
    await sleep(500);
    const air = await evalJs(`document.querySelector('.air').textContent.replace(/\\s/g, ' ')`);
    check('le CO₂ s’affiche en direct sur l’accueil, avec son niveau', air.includes('1 650') && air.includes('aérez'), air);
    // Historique fabriqué dans la page seulement : le service en met 5 minutes à garder une première mesure.
    await evalJs(`(() => {
      const real = window.fetch; window.realFetch = real;
      window.fetch = (path, init) => {
        if (!String(path).includes('/history')) return real(path, init);
        const to = Date.now(); const bucket = 300000; const from = to - 86400000;
        const points = Array.from({ length: 288 }, (_, i) => ({ at_ms: from + i * bucket, co2_ppm: 700 + 5 * i, pm25_ugm3: 4, temperature_c: 21, humidity_pct: 45 }))
          .filter((_, i) => i < 100 || i > 130);
        return Promise.resolve(new Response(JSON.stringify({ from_ms: from, to_ms: to, bucket_ms: bucket, points }), { headers: { 'Content-Type': 'application/json' } }));
      };
    })()`);
    await evalJs(`document.querySelector('.air').click()`);
    await sleep(800);
    await evalJs(`document.querySelector('#sensor-sheet svg[tabindex]').dispatchEvent(new KeyboardEvent('keydown', { key: 'End' }))`);
    await sleep(200);
    const plot = JSON.parse(await evalJs(`JSON.stringify({ lines: document.querySelectorAll('#sensor-sheet .series').length, rows: document.querySelectorAll('#sensor-sheet tbody tr').length, limit: document.querySelector('#sensor-sheet .limit-name')?.textContent, tip: document.querySelector('#sensor-sheet .tip strong').textContent, wide: document.getElementById('sensor-sheet').scrollWidth > document.getElementById('sensor-sheet').clientWidth })`));
    check('la courbe de CO₂ montre un trou sans mesure, le repère, la valeur choisie et le tableau',
      plot.lines === 2 && plot.rows === 257 && /1\s400/.test(plot.limit) && /^2\s135/.test(plot.tip) && !plot.wide, JSON.stringify(plot));
    await evalJs(`document.getElementById('sensor-sheet').close(); window.fetch = window.realFetch`);
    await readings(850);
  } else {
    console.log('INFO  boutons et capteurs simulés : sans objet avec le backend réel');
  }
  // Aucun « null » affiché à la place d'un élément absent.
  await evalJs(`document.getElementById('open-settings').click()`);
  await sleep(400);
  check('aucun texte « null » ni « undefined » à l’écran', (await evalJs(`/\\b(null|undefined)\\b/.test(document.body.innerText)`)) === false);
  await evalJs(`document.getElementById('settings-sheet').close()`);

  // Modèle « Savane » depuis la pièce : créé et activé, couleur sur l'E14, blanc sur l'E27.
  await evalJs(inRoom(`[...r.querySelectorAll('.scene-play')].find((b) => b.textContent.includes('Savane')).click();`));
  await sleep(500);
  await evalJs(`(() => { const i = document.querySelector('#scene-sheet input[type=text]'); i.value = 'Contrôle Savane'; i.dispatchEvent(new Event('input')); })()`);
  await clickText('#scene-sheet button', 'Créer et activer');
  await sleep(2000);
  const e14 = (await api(`/api/devices/${E14}`)).body.state;
  const e27 = (await api(`/api/devices/${E27}`)).body.state;
  check('la scène « Savane » s’applique : couleur sur l’E14, blanc sur l’E27', e14.color_mode === 'color' && e27.color_mode === 'color_temperature' && e27.color === null,
    `E14 ${e14.color_mode}, E27 ${e27.color_mode}`);
  const tile = await evalJs(inRoom(`return [...r.querySelectorAll('.scene-name')].some((n) => n.textContent === 'Contrôle Savane');`));
  check('la scène apparaît dans la bande de la pièce', tile === true,
    tile ? '' : await evalJs(`JSON.stringify(window.localux.state.scenes.map((x) => [x.name, x.room_id]))`));

  // Modèle « Coucher de soleil » : aperçu local, puis essai sur les lampes et arrêt depuis le bandeau.
  await evalJs(`location.hash = '#scenes'`);
  await sleep(500);
  await evalJs(`[...document.querySelectorAll('#view-scenes .scene-tile.template .scene-play')].find((b) => b.textContent.includes('Coucher de soleil')).click()`);
  await sleep(600);
  const preview = JSON.parse(await evalJs(`JSON.stringify({ rows: document.querySelectorAll('#scene-sheet .pv-row').length, note: document.querySelector('#scene-sheet .preview + .hint').textContent })`));
  check('aperçu du coucher de soleil calculé sur le téléphone (une ligne par lampe)', preview.rows === 2, preview.note);
  const shownRuns = () => evalJs(`document.querySelectorAll('#view-scenes .run').length`);
  await clickText('#scene-sheet button', 'Essayer');
  await sleep(1500);
  const runs = await shownRuns();
  check("l'essai tourne sur le Pi et s'affiche dans le bandeau « en cours »", runs === 1, `${runs} exécution(s)`);
  await clickText('#view-scenes .run button', 'Arrêter');
  await sleep(1200);
  const left = (await api('/api/runs')).body.length;
  check('« Arrêter » termine l’exécution', (await shownRuns()) === 0 && left === 0, `${left} exécution(s) sur le Pi`);
  // Nouvel essai, puis fermeture de l'éditeur : l'essai s'arrête avec lui.
  await clickText('#scene-sheet button', 'Essayer');
  await sleep(1500);
  const again = await shownRuns();
  await evalJs(`document.getElementById('scene-sheet').close()`);
  // L'évènement « close » d'un dialogue part à l'image suivante ; sans affichage, le navigateur
  // peut n'en produire aucune (constaté : 1 essai sur 4 sans évènement). Une capture en force une.
  await send('Page.captureScreenshot', { format: 'png' });
  await sleep(1200);
  const after = (await api('/api/runs')).body.length;
  check('fermer l’éditeur arrête l’essai', again === 1 && after === 0 && (await shownRuns()) === 0, `${again} puis ${after} exécution(s)`);

  // Réveil : création depuis l'onglet, prochaine occurrence affichée.
  await evalJs(`location.hash = '#reveils'`);
  await sleep(500);
  await clickText('#view-reveils button', 'Nouveau réveil');
  await sleep(500);
  await evalJs(`(() => { const n = document.querySelector('#alarm-sheet input[type=text]'); n.value = 'Contrôle réveil'; n.dispatchEvent(new Event('input')); })()`);
  check('la minuterie du nouveau réveil est désactivée par défaut', (await evalJs(`document.getElementById('alarm-auto-off').value`)) === '');
  await evalJs(`document.getElementById('alarm-auto-off').value = '20'`);
  await clickText('#alarm-sheet button', 'Enregistrer');
  await sleep(1500);
  const alarm = await evalJs(`(() => { const a = [...document.querySelectorAll('.alarm')].find((x) => x.textContent.includes('Contrôle réveil')); return a ? a.querySelector('.alarm-next').textContent : null; })()`);
  check('le réveil apparaît avec sa prochaine occurrence', typeof alarm === 'string' && alarm.startsWith('Prochain'), alarm ?? 'absent');
  const alarmCard = `Array.from(document.querySelectorAll('.alarm')).find((x) => x.textContent.includes('Contrôle réveil'))`;
  const timerOnCard = await evalJs(`${alarmCard}?.textContent.includes('Extinction après 20 min')`);
  await evalJs(`${alarmCard}?.querySelector('.alarm-open').click()`);
  const savedTimer = await evalJs(`document.getElementById('alarm-auto-off')?.value`);
  check('la minuterie est enregistrée, affichée sur la carte et restaurée dans le formulaire', timerOnCard === true && savedTimer === '20');
  await evalJs(`document.getElementById('alarm-sheet').close()`);
  check('aucun défilement horizontal à 412 px (onglet Horaires)', (await evalJs('document.documentElement.scrollWidth <= window.innerWidth')) === true);

  // Couvre-feu sur la seule pièce du contrôle (les pièces existantes sont décochées), prochaine extinction affichée.
  await clickText('#view-reveils button', 'Nouveau couvre-feu');
  await sleep(500);
  await evalJs(`(() => {
    const s = document.getElementById('curfew-sheet');
    const n = s.querySelector('input[type=text]'); n.value = 'Contrôle couvre-feu'; n.dispatchEvent(new Event('input'));
    for (const label of s.querySelectorAll('.checklist label')) {
      const box = label.querySelector('input[type=checkbox]');
      if (box.checked !== (label.querySelector('span').textContent === 'Contrôle salon')) box.click();
    }
  })()`);
  await clickText('#curfew-sheet button', 'Enregistrer');
  await sleep(1500);
  const curfew = await evalJs(`(() => { const a = [...document.querySelectorAll('.curfew')].find((x) => x.textContent.includes('Contrôle couvre-feu')); return a ? a.querySelector('.alarm-next').textContent : null; })()`);
  const saved = (await api('/api/curfews')).body.find((c) => c.name === 'Contrôle couvre-feu');
  const salonId = (await api('/api/rooms')).body.find((r) => r.name === 'Contrôle salon')?.id;
  check('le couvre-feu apparaît avec sa prochaine extinction, sur la seule pièce du contrôle',
    typeof curfew === 'string' && curfew.startsWith('Prochaine extinction') && JSON.stringify(saved?.rooms) === JSON.stringify([salonId]),
    `${curfew ?? 'absent'} ; pièces ${JSON.stringify(saved?.rooms)}`);
  if (saved) await api(`/api/curfews/${saved.id}`, { method: 'DELETE' });

  // Extinction au départ : le réglage est unique, un réglage existant n'est jamais touché (backend simulé seulement).
  if (backend === 'sim') {
    await api('/api/sim/presence', { method: 'PUT', body: '{"sighting":"seen"}' });
    await clickText('#view-reveils button', 'Configurer');
    await sleep(500);
    await evalJs(`(() => {
      const s = document.getElementById('presence-sheet');
      const n = s.querySelector('input[type=text]'); n.value = '192.168.1.20'; n.dispatchEvent(new Event('input'));
      s.querySelector('.segmented button[data-value="15"]').click();
      for (const label of s.querySelectorAll('.checklist label')) {
        const box = label.querySelector('input[type=checkbox]');
        if (box.checked !== (label.querySelector('span').textContent === 'Contrôle salon')) box.click();
      }
    })()`);
    await clickText('#presence-sheet button', 'Enregistrer');
    await sleep(1500);
    const presence = (await api('/api/presence')).body;
    const shown = await evalJs(`document.querySelector('.presence')?.textContent ?? null`);
    check("l'extinction au départ est enregistrée et la carte dit que le téléphone est vu",
      presence.enabled === true && presence.phone === '192.168.1.20' && presence.delay_min === 15
        && JSON.stringify(presence.rooms) === JSON.stringify([salonId]) && shown?.includes('Téléphone vu sur le Wi-Fi') === true, shown ?? 'absente');
    await evalJs(`document.querySelector('.presence .switch').click()`);
    await sleep(1000);
    check("l'interrupteur de la carte désactive l'extinction au départ",
      (await api('/api/presence')).body.enabled === false && (await evalJs(`document.querySelector('.presence .alarm-next').textContent`)) === 'Désactivé');
    await api('/api/presence', { method: 'PUT', body: '{"enabled":false,"phone":null,"delay_min":10,"rooms":[]}' });
  } else {
    console.log('INFO  extinction au départ : réglage existant laissé tel quel');
  }
  await evalJs(`location.hash = '#maison'`);
  await sleep(300);

  // Raccourcis de l'icône : l'application ouverte sur « /?action=… » agit une fois, puis l'adresse revient à « / ».
  const lampsOn = async () => [(await api(`/api/devices/${E14}`)).body.state.on, (await api(`/api/devices/${E27}`)).body.state.on];
  await api(`/api/devices/${E14}/state`, { method: 'PUT', body: '{"on":true}' });
  await api(`/api/devices/${E27}/state`, { method: 'PUT', body: '{"on":true}' });
  await send('Page.navigate', { url: new URL('/?action=eteindre', url).href });
  await sleep(4000);
  let lamps = await lampsOn();
  const cleaned = await evalJs('location.search');
  check('raccourci « Tout éteindre » : les deux lampes s’éteignent, l’adresse revient à « / »',
    lamps.every((on) => on === false) && cleaned === '', `allumées ${JSON.stringify(lamps)}, adresse « ${cleaned} »`);
  await send('Page.navigate', { url: new URL('/?action=allumer', url).href });
  await sleep(4000);
  lamps = await lampsOn();
  check('raccourci « Tout allumer » : les deux lampes s’allument', lamps.every((on) => on === true), `allumées ${JSON.stringify(lamps)}`);

  // 6. PWA : manifeste, installabilité, service worker, cache, ouverture hors ligne.
  const manifest = await send('Page.getAppManifest');
  const mErrors = manifest.result?.errors ?? [];
  check('manifeste lisible sans erreur', mErrors.length === 0, mErrors.map((e) => e.message).join('; '));
  const declared = JSON.parse(await evalJs(`fetch('/manifest.webmanifest').then((r) => r.json()).then((m) => JSON.stringify((m.shortcuts || []).map((x) => x.url)))`));
  check('raccourcis de l’icône déclarés : « Tout éteindre » et « Tout allumer »',
    declared.join() === '/?action=eteindre,/?action=allumer', declared.join(', '));
  // Accès à distance (nom Tailscale) : application installée sous un autre nom, repère dans l'en-tête.
  const remote = hostname.endsWith('.ts.net');
  const shown = JSON.parse(await evalJs(`fetch('/manifest.webmanifest').then((r) => r.json()).then((m) => JSON.stringify({
    name: m.short_name, badge: !document.getElementById('remote').hidden }))`));
  check(remote ? 'accès à distance : application « Localux distant » et repère « À distance »'
    : 'accès local : application « Localux », sans repère « À distance »',
  shown.name === (remote ? 'Localux distant' : 'Localux') && shown.badge === remote, `${shown.name}, repère ${shown.badge}`);
  const inst = await send('Page.getInstallabilityErrors');
  const errors = inst.result?.installabilityErrors ?? [];
  check("aucune erreur d'installabilité signalée par le navigateur", errors.length === 0, errors.map((e) => e.errorId).join(', '));
  check('service worker enregistré', (await evalJs(`navigator.serviceWorker.getRegistration().then(r => !!r && !!(r.active || r.installing || r.waiting))`)) === true);
  await sleep(1500);
  const cached = await evalJs(`caches.keys().then(async ks => ks.length ? (await (await caches.open(ks[0])).keys()).length : 0)`);
  check("coquille de l'application mise en cache", cached >= 11, `${cached} entrées`);
  const leaked = await evalJs(`caches.keys().then(async ks => { for (const k of ks) { for (const r of await (await caches.open(k)).keys()) { if (new URL(r.url).pathname.startsWith('/api/')) return true; } } return false; })`);
  check("aucune réponse d'API mise en cache (état et jeton jamais stockés par le service worker)", leaked === false);

  await send('Network.emulateNetworkConditions', { offline: true, latency: 0, downloadThroughput: 0, uploadThroughput: 0 });
  await send('Page.navigate', { url });
  await sleep(3500);
  const offlineTitle = await evalJs('document.title');
  check("l'application s'ouvre hors ligne depuis le cache", offlineTitle === (remote ? 'Localux à distance' : 'Localux'), offlineTitle);
  check("l'indicateur annonce « Hors ligne »", (await evalJs(`document.getElementById('conn').textContent`)) === 'Hors ligne');
  await send('Network.emulateNetworkConditions', { offline: false, latency: 0, downloadThroughput: -1, uploadThroughput: -1 });

  // Remise à zéro : ce que le contrôle a créé est supprimé, les lampes simulées sont éteintes.
  await send('Page.navigate', { url });
  await sleep(3000);
  for (const list of ['/api/alarms', '/api/curfews', '/api/scenes', '/api/rooms']) {
    for (const item of (await api(list)).body) {
      if (item.name.startsWith('Contrôle')) await api(`${list}/${item.id}`, { method: 'DELETE' });
    }
  }
  await api(`/api/devices/${E27}/state`, { method: 'PUT', body: '{"on":false}' });
  await api(`/api/devices/${E14}/state`, { method: 'PUT', body: '{"on":false}' });
  ws.close();
} finally {
  // Sous Windows, le lanceur du navigateur rend la main aussitôt : on ferme tous les processus qui utilisent le profil
  // jetable, sinon ils gardent le port de débogage et le profil (jeton déjà enregistré au contrôle suivant).
  if (process.platform === 'win32') {
    const filter = `Get-CimInstance Win32_Process -Filter "Name='${basename(edge)}'" | Where-Object { $_.CommandLine -like '*${profile.replaceAll("'", "''")}*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }`;
    spawnSync('powershell', ['-NoProfile', '-Command', filter], { stdio: 'ignore' });
  } else proc.kill();
  await sleep(800);
  try { rmSync(profile, { recursive: true, force: true }); } catch { /* le profil jetable sera supprimé plus tard */ }
}
console.log(failures === 0 ? 'TOUS LES CONTRÔLES PASSENT' : `${failures} échec(s)`);
process.exit(failures === 0 ? 0 : 1);
