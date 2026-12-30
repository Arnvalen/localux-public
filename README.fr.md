# Localux

**Piloter des ampoules Matter depuis un Raspberry Pi, sans cloud ni compte.**

[English version](README.md)

<p>
  <img src="docs/images/home.webp" width="260" alt="Accueil de l'application : pièces, curseurs de luminosité, scènes et carte d'une lampe">
  <img src="docs/images/scenes.webp" width="260" alt="Page des scènes de l'application, avec les modèles">
</p>

Localux est un petit serveur écrit en Rust. Il tourne sur un Raspberry Pi, parle par radio à des ampoules Matter over Thread et fournit sa propre application web, qu'on installe sur le téléphone depuis le navigateur. Les scènes, les réveils lumineux et les horaires tournent sur le Pi. Ils marchent donc avec le téléphone éteint ou sans Internet.

Je l'ai écrit pour avoir ce que propose Philips Hue, avec des ampoules moins chères.

## Est-ce pour vous ?

| Votre situation | Conseil |
|---|---|
| Vous voulez lire une application Matter complète en Rust, de la file radio à l'interface | Oui, commencez par l'[organisation du code](#organisation) |
| Vous avez un Raspberry Pi, une clé USB Thread et quelques ampoules Matter, et le terminal ne vous fait pas peur | Oui, mais lisez d'abord les [limites](#limites) |
| Vous voulez seulement voir l'application | Lancez-la avec les [ampoules simulées](#lessayer-sans-matériel) |
| Vous voulez des capteurs, des prises, beaucoup de marques ou un produit suivi | Prenez [Home Assistant](https://www.home-assistant.io/) |

## Ce qu'il fait

- Des pièces, avec des cartes à la couleur réelle de chaque lampe, les blancs, une roue des couleurs et « Tout éteindre ».
- Des scènes fixes, en boucle ou en progression. Elles s'adaptent à chaque ampoule : une ampoule blanche ne reçoit jamais de couleur.
- Des réveils en lever de soleil et des couvre-feux, justes aussi aux changements d'heure.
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

Ouvrez <https://localhost:8443>. Deux ampoules simulées vous attendent, une en couleur et une blanche. Le navigateur affiche un avertissement sur le certificat, parce que le programme vient de créer sa propre autorité de certification dans `data/tls/`.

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
| `deploy/`, `scripts/` | Installation, entretien et contrôles |

La partie que j'ai le plus reprise est l'[envoi des commandes](docs/NETWORK-COMMANDS.md) :

- **Une file par ampoule.** Une ampoule qui ne répond pas ne ralentit pas les autres.
- **Écrites avant d'être envoyées.** Les commandes manuelles vont d'abord dans SQLite. Après une coupure de courant, celles qui sont encore valables repartent.
- **Un accusé de réception n'est pas un état.** Une ampoule peut accepter une commande sans obéir. Localux relit son état, et l'application vous le dit s'il n'a pas pu le confirmer.

Sur mon Raspberry Pi 3B, l'accusé de réception arrivait en 123 ms et 128 ms (médianes des deux ampoules).

## Limites

- Essayé avec **deux ampoules d'une seule marque**, sur un seul Raspberry Pi. D'autres lampes Matter marchent peut-être, je n'en ai essayé aucune.
- Des lampes seulement. Ni capteurs, ni prises, ni interrupteurs.
- La version 1.1.2 passe les tests automatiques, mais n'a pas encore tourné sur les vraies ampoules. Mon Pi utilise la 1.1.1.
- La clé Thread décroche parfois quelques secondes. Localux réessaie, mais je n'ai pas trouvé la cause.
- Il lit ce que l'ampoule déclare. Il ne peut pas voir si elle éclaire vraiment.
- C'est un projet personnel, pas un produit certifié Matter.

## Tests

```bash
cargo test --workspace                             # ampoules simulées, sans radio
node --test scripts/command-transport-check.mjs    # file de commandes côté téléphone
bash scripts/wifi-watchdog-check.sh                # décisions du chien de garde Wi-Fi
```

Pour développer : [docs/DEV.md](docs/DEV.md).

## Avec l'aide d'une IA

Le code, les tests et la documentation ont été écrits avec un assistant d'IA. Le besoin, les contraintes et les décisions viennent de moi.

## Licence

[Apache-2.0](LICENSE). Vous pouvez l'utiliser, le modifier et le redistribuer, y compris dans un produit commercial. Si vous le redistribuez, gardez le fichier [NOTICE](NOTICE), qui cite ce projet.

Matter, Thread, IKEA, Philips Hue, Raspberry Pi, Sonoff et Tailscale sont des marques de leurs propriétaires. Localux n'est lié à aucun d'eux.

Plus de détails sur le projet : [arnvalen.ch](https://arnvalen.ch/projets/localux.html).
