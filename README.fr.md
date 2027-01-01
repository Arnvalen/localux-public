# Localux

**Piloter des ampoules Matter depuis un Raspberry Pi, sans cloud ni compte.**

[English version](README.md)

<p>
  <img src="docs/images/home.webp" width="260" alt="Accueil de l'application, en simulation : capteur d'air, pièces, curseurs de luminosité, scènes et cartes des lampes">
  <img src="docs/images/scenes.webp" width="260" alt="Page des scènes de l'application, avec les modèles">
  <img src="docs/images/schedules.webp" width="260" alt="Page des horaires de l'application, en simulation : couvre-feu et extinction au départ">
</p>

Localux est un petit serveur écrit en Rust. Il tourne sur un Raspberry Pi, parle par radio à des ampoules Matter over Thread et fournit sa propre application web, qu'on installe sur le téléphone depuis le navigateur. Les scènes, les réveils lumineux et les horaires tournent sur le Pi. Ils marchent donc avec le téléphone éteint ou sans Internet.

Je l'ai écrit pour avoir ce que propose Philips Hue, avec des ampoules moins chères.

## Est-ce pour vous ?

| Votre situation | Conseil |
|---|---|
| Vous voulez lire une application Matter complète en Rust, de la file radio à l'interface | Oui, commencez par l'[organisation du code](#organisation) |
| Vous avez un Raspberry Pi, une clé USB Thread et quelques ampoules Matter, et le terminal ne vous fait pas peur | Oui, mais lisez d'abord les [limites](#limites) |
| Vous voulez seulement voir l'application | Lancez-la avec les [ampoules simulées](#lessayer-sans-matériel) |
| Vous voulez des détecteurs de mouvement, des prises, beaucoup de marques ou un produit suivi | Prenez [Home Assistant](https://www.home-assistant.io/) |

## Ce qu'il fait

- Des pièces, avec une luminosité et une teinte ou une couleur pour toute la pièce, des cartes à la couleur réelle de chaque lampe, et « Tout éteindre ».
- Des scènes fixes, en boucle ou en progression. Elles s'adaptent à chaque ampoule : une ampoule blanche ne reçoit jamais de couleur.
- Des réveils en lever de soleil et des couvre-feux, justes aussi aux changements d'heure.
- L'extinction au départ. Toutes les 30 s, le Pi regarde si votre téléphone est sur le Wi-Fi de la maison, et il éteint les pièces choisies quand le téléphone est parti depuis 5 à 30 minutes. Il n'utilise aucune position, et il n'y a rien à installer sur le téléphone.
- Les boutons sans fil Matter (appui court, double ou long) et les capteurs d'air (CO₂, PM2,5, température, humidité), avec un historique de 30 jours. Pour l'instant, cette partie n'a tourné qu'en [simulation](#limites).
- Un jeton d'accès, et du HTTPS avec une autorité de certification locale qui ne peut certifier que des noms et des adresses privés.
- Un accès à distance facultatif par [Tailscale](https://tailscale.com/), sans rien ouvrir sur Internet.
- Une sauvegarde et une restauration, pour ne pas réappairer toutes les ampoules si la carte SD meurt.

## L'essayer sans matériel

Il faut [Rust](https://rustup.rs) 1.89 ou plus récent et un compilateur C.

```bash
git clone https://github.com/Arnvalen/localux-public
cd localux-public
cargo run -p localux-server -- serve
```

Ouvrez <https://localhost:8443>. Deux ampoules simulées vous attendent, une en couleur et une blanche, avec un bouton et un capteur d'air simulés. Le navigateur affiche un avertissement sur le certificat, parce que le programme vient de créer sa propre autorité de certification dans `data/tls/`.

## L'installer sur un Raspberry Pi

C'est le matériel que j'utilise chez moi, et le seul que j'ai essayé :

| Élément | Modèle |
|---|---|
| Ordinateur | Raspberry Pi 3B, Raspberry Pi OS Lite 64 bits (Trixie) |
| Radio Thread | Sonoff ZBDongle-E, avec un firmware RCP OpenThread |
| Ampoules | IKEA KAJPLATS E14 (couleur) et E27 (blanche) |
| Téléphone | Android, Chrome |

Le [guide d'installation](docs/DEPLOY.md) couvre la carte SD, le routeur de bordure, l'appairage, l'accès à distance et les sauvegardes. Les scripts du PC sont écrits pour PowerShell sous Windows. Le guide donne les commandes équivalentes pour Linux.

## Organisation

| Dossier | Rôle |
|---|---|
| `crates/localux-domain` | Appareils, capacités, scènes, réveils. Ne connaît ni Matter ni le réseau |
| `crates/localux-matter` | Interface `MatterBackend`, avec un adaptateur simulé et un réel, fondé sur [`matter-controller`](https://crates.io/crates/matter-controller) |
| `crates/localux-store` | Stockage SQLite |
| `crates/localux-server` | API HTTPS, moteur de scènes, ordonnanceur, files de commandes, interface embarquée |
| `frontend/` | Application web en modules JavaScript simples, sans dépendance ni étape de construction |
| `vendor/matter-controller` | Copie de la bibliothèque Matter avec [une correction](vendor/matter-controller/LOCALUX.md) : elle oublie une commande que plus personne n'attend |
| `deploy/`, `scripts/` | Installation, entretien et contrôles |

La partie que j'ai le plus reprise est l'[envoi des commandes](docs/NETWORK-COMMANDS.md) :

- **Une file par ampoule.** Une ampoule qui ne répond pas ne ralentit pas les autres.
- **Seule la dernière volonté est envoyée.** Un réglage remplacé par un plus récent ne quitte pas la file, et « éteindre » annule tout ce qui attend.
- **Écrites avant d'être envoyées.** Les commandes manuelles vont d'abord dans SQLite. Après une coupure de courant, celles qui sont encore valables repartent.
- **Un accusé de réception n'est pas un état.** Une ampoule peut accepter une commande sans obéir. Localux relit son état, et l'application vous le dit s'il n'a pas pu le confirmer.

La file a un [modèle mathématique](docs/THEORIE-FILE.md). [Lean](https://lean-lang.org/) vérifie les preuves que l'ampoule finit dans le dernier état accusé, malgré les messages perdus, en retard ou en double, et qu'aucune file qui ignore l'avenir ne garantit une attente plus courte quand les réglages se remplacent. Les preuves portent sur le modèle. Le code Rust y est relié par des essais aléatoires.

Sur mon Raspberry Pi 3B, l'API a répondu en 175 ms et 113 ms (médianes de 12 commandes par ampoule), accusé de réception compris.

## Limites

- Essayé avec **deux ampoules d'une seule marque**, sur un seul Raspberry Pi. D'autres lampes Matter marchent peut-être, je n'en ai essayé aucune.
- Ni prises, ni détecteurs de mouvement. Les boutons et les capteurs d'air sont écrits et testés en simulation, mais je n'en ai pas encore, donc ils n'ont jamais été appairés en vrai.
- Mon Pi utilise la version 1.3.2. La nouvelle file de commandes n'a tourné sur les vraies ampoules que dans des conditions normales. Je n'ai pas encore coupé le courant d'une ampoule pour voir si tout revient en ordre. La teinte de pièce et l'extinction au départ ont été essayées sur les vraies ampoules, une fois chacune. Deux corrections de la 1.1.2 ne l'ont pas été : ce qui se passe après une erreur radio pendant la description d'une ampoule, et quand une ampoule tarde à répondre juste avant une extinction.
- Le départ n'est constaté que par le Wi-Fi. Couper le Wi-Fi du téléphone, ou une batterie vide, compte comme un départ. Si la box donne une autre adresse au téléphone, il faut la changer dans l'application.
- La clé Thread décroche parfois quelques secondes. Localux réessaie, mais je n'ai pas trouvé la cause.
- Il lit ce que l'ampoule déclare. Il ne peut pas voir si elle éclaire vraiment.
- L'ampoule E14 a un défaut (micrologiciel 1.2.0) : quand des fondus de couleur et de luminosité s'enchaînent sans pause, comme dans le réveil avant la 1.3.2, elle scintille, puis reste allumée alors qu'elle se déclare éteinte. Je l'ai constaté cinq fois sur cinq. Chaque fondu finit maintenant 1 s avant le suivant, et les deux essais faits avec cette pause se sont bien passés. Je ne connais pas la cause exacte dans l'ampoule. Si elle se bloque, il faut l'allumer, choisir du bleu, puis l'éteindre.
- C'est un projet personnel, pas un produit certifié Matter.

## Tests

```bash
cargo test --workspace                             # ampoules simulées, sans radio
node --test scripts/command-transport-check.mjs    # file de commandes côté téléphone
bash scripts/wifi-watchdog-check.sh                # décisions du chien de garde Wi-Fi
lean docs/preuve/File.lean                         # preuves de la file de commandes (Lean 4.37.1)
```

Pour développer : [docs/DEV.md](docs/DEV.md).

## Avec l'aide d'une IA

Le code, les tests et la documentation ont été écrits avec un assistant d'IA. Le besoin, les contraintes et les décisions viennent de moi.

## Licence

[Apache-2.0](LICENSE). Vous pouvez l'utiliser, le modifier et le redistribuer, y compris dans un produit commercial. Si vous le redistribuez, gardez le fichier [NOTICE](NOTICE), qui cite ce projet.

Matter, Thread, IKEA, Philips Hue, Raspberry Pi, Sonoff et Tailscale sont des marques de leurs propriétaires. Localux n'est lié à aucun d'eux.

Plus de détails sur le projet : [arnvalen.ch](https://arnvalen.ch/projets/localux.html).
