'use strict';

// Coquille de l'application en cache pour l'ouverture hors ligne. Les appels /api/ ne
// sont jamais mis en cache : l'état affiché vient toujours du service.
const CACHE = 'localux-shell-v10';
const SHELL = [
  '/', '/app.js', '/commands.js', '/state.js', '/ui.js', '/color.js', '/scenes.js', '/alarms.js', '/curfews.js', '/presence.js', '/accessories.js',
  '/style.css',
  '/manifest.webmanifest', '/icon-192.png', '/icon-512.png',
];

self.addEventListener('install', (event) => {
  event.waitUntil(
    caches.open(CACHE).then((cache) => cache.addAll(SHELL)).then(() => self.skipWaiting()),
  );
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) => Promise.all(keys.filter((k) => k !== CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  );
});

self.addEventListener('fetch', (event) => {
  const { request } = event;
  const url = new URL(request.url);
  if (request.method !== 'GET' || url.origin !== self.location.origin || url.pathname.startsWith('/api/')) {
    return;
  }
  // Ouverture par un raccourci de l'icône (« /?action=… ») : même page que « / », hors ligne compris.
  const key = request.mode === 'navigate' && url.pathname === '/' ? '/' : request;
  // Cache d'abord, revalidation en arrière-plan.
  event.respondWith(
    caches.open(CACHE).then(async (cache) => {
      const cached = await cache.match(key);
      const network = fetch(request)
        .then((response) => {
          if (response.ok) cache.put(key, response.clone());
          return response;
        })
        .catch(() => cached || Response.error());
      return cached || network;
    }),
  );
});
