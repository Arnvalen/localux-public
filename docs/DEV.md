# Développement

Localux est développé sous Windows 11. Les tests, clippy et la compilation pour le Pi fonctionnent aussi sous Linux.

## Outils requis

| Outil | Version utilisée | Installation |
|---|---|---|
| Rust | 1.89 ou plus récent | https://rustup.rs (sous Windows : Build Tools Visual Studio 2022) |
| Cible ARM64 | `aarch64-unknown-linux-gnu` | `rustup target add aarch64-unknown-linux-gnu` |
| zig | 0.17.0 | `winget install zig.zig`, ou https://ziglang.org/download |
| cargo-zigbuild | 0.24.0 | `cargo install cargo-zigbuild --locked` |
| clippy, rustfmt | — | `rustup component add clippy rustfmt` |
| Node.js | 26 (régénération des icônes, tests d'interface) | optionnel |

Aucun Docker, aucune machine virtuelle : zig sert de compilateur C et d'éditeur de liens pour la cible Linux.

## Commandes

```powershell
cargo test --workspace                 # 225 tests (domaine, persistance, transport, adaptateur simulé, conversions Matter, API, moteur, réveils, couvre-feux, extinction au départ, boutons et capteurs, TLS, interface)
node --test scripts/command-transport-check.mjs # regroupement, pertes et idempotence côté téléphone
cargo clippy -p localux-server --features matter --all-targets   # code de l'adaptateur Matter réel (sans BLE sur Windows)
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
cargo run -p localux-server -- serve   # https://localhost:8443 (adaptateur simulé)
.\scripts\build-arm64.ps1              # binaire Linux ARM64 : target\aarch64-unknown-linux-gnu\release\localux
node scripts/gen-icons.mjs             # régénère frontend/icon-*.png et frontend/shortcut-*.png
```

Compiler pour le Pi depuis Linux, sans les scripts PowerShell :

```bash
cargo zigbuild --release --target aarch64-unknown-linux-gnu.2.36 -p localux-server --features matter,ble
```

Organisation du code :

| Dossier | Rôle |
|---|---|
| `crates/localux-domain` | Appareils, capacités, commandes, pièces, scènes (format compact, plan, reprise), réveils et couvre-feux (fuseau, changements d'heure), suivi du téléphone (`presence.rs`), boutons et capteurs (`accessory.rs`) |
| `crates/localux-store` | SQLite (WAL) : pièces, noms, scènes, réveils, couvre-feux, extinction au départ (`presence.rs`), exécutions en cours, actions des boutons et mesures (`accessories.rs`) |
| `crates/localux-matter` | Interface `MatterBackend`, adaptateur simulé (`sim.rs`) et adaptateur réel `matter-controller` (`controller.rs`, feature `matter` ; appairage BLE avec la feature `ble`), conversions Matter (`convert.rs`), boutons et capteurs réels (`accessory.rs`), tri des appuis rejoués (`press.rs`) |
| `crates/localux-server` | Binaire `localux` : API HTTPS (`app.rs`, `catalog.rs` pour pièces, scènes, réveils et couvre-feux), moteur d'exécution (`engine.rs`), ordonnanceur des réveils et des couvre-feux (`alarms.rs`), boutons et capteurs (`accessories.rs`), extinction au départ (`presence.rs`), suivi des adresses pour le certificat (`net.rs`), interface embarquée (`web.rs`) |
| `crates/localux-server/src/commands.rs` | Transport partagé : file bornée par appareil, admission durable, idempotence, reprises, échéance et lecture d'état |
| `frontend/` | PWA en modules ES sans dépendance : `app.js` (accueil, réglages, direct), `scenes.js` (modèles, génération des points clés, éditeur), `alarms.js` (onglet Horaires), `curfews.js`, `presence.js` (extinction au départ), `accessories.js` (boutons, capteur et sa courbe), `commands.js` (envoi des commandes), `ui.js`, `color.js`, `state.js` |

**Boutons et capteurs simulés** : l'adaptateur simulé fournit une télécommande `sim-bilresa` et un capteur `sim-alpstuga`. `POST /api/sim/accessories/sim-bilresa/press` avec `{"button":1,"press":"short"}` (`double`, `long`) simule un appui ; `PUT /api/sim/accessories/sim-alpstuga` avec `{"readings":{"co2_ppm":1650}}` ou `{"availability":"disconnected"}` change le capteur.

**Téléphone simulé** : avec l'adaptateur simulé, `PUT /api/sim/presence` avec `{"sighting":"seen"}` (`gone`, `unsure`) fixe le résultat des recherches suivantes. La vraie recherche s'essaie sur un réseau avec le test ignoré `a_real_phone_is_seen_and_a_free_address_is_gone` (variables `LOCALUX_TEST_PHONE`, adresse d'un téléphone présent, et `LOCALUX_TEST_FREE`, adresse libre).

Contrat et limites du transport : [NETWORK-COMMANDS.md](NETWORK-COMMANDS.md). Modèle et preuves : [THEORIE-FILE.md](THEORIE-FILE.md) ; `lean docs/preuve/File.lean` les vérifie (Lean 4.37.1, installé par [elan](https://github.com/leanprover/elan)). Bibliothèque Matter modifiée : [LOCALUX.md](../vendor/matter-controller/LOCALUX.md). Les tests n'exécutent aucune commande sur les vraies lampes.

Les tests du moteur et des réveils suspendent le temps de Tokio (`start_paused`) : 20 minutes de scène passent en quelques millisecondes. Le contrôle de bout en bout de la PWA dans Edge est `scripts/pwa-check.mjs` (voir DEPLOY.md).

Les mêmes actions existent comme tâches VS Code (`Terminal > Exécuter une tâche`, fichier `.vscode/tasks.json`).

**Version** : numéro de `Cargo.toml` (`[workspace.package]`) et commit Git ajouté par `crates/localux-server/build.rs`, par exemple `localux 1.3.0 (a1b2c3d)` ; « modifié » s'ajoute si les sources compilées ne sont pas celles du commit. À vérifier après chaque installation : `ssh pi@<hôte> /opt/localux/bin/localux --version`.

Au premier lancement, `localux serve` crée dans `data\tls\` l'autorité de certification locale et le certificat du serveur. Le dossier `data\` est ignoré par Git.

## Pièges rencontrés

- **zig introuvable dans une session déjà ouverte (Windows)** : winget modifie le PATH utilisateur, mais pas celui des terminaux existants. Rouvrez le terminal ; les scripts du dépôt retrouvent zig tout seuls.
- **`curl` sous Windows et la CA locale** : curl (Schannel) répond « the revocation status is unknown » parce que la CA locale n'a ni CRL ni OCSP. Ajoutez `--ssl-no-revoke` pour les essais en ligne de commande : `curl --ssl-no-revoke --cacert data\tls\ca.crt https://localhost:8443/api/health`.
- **Scripts PowerShell** : Windows PowerShell 5.1 lit un script UTF-8 sans BOM comme de l'ANSI. Les fichiers `scripts\*.ps1` sont enregistrés avec BOM ; conservez-le.
- **`libdbus-sys` (feature BLE)** : il faut activer sa feature `vendored` (voir `crates/localux-matter/Cargo.toml`), sinon `pkg-config` fait échouer la compilation croisée.
