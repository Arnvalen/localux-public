# Déploiement sur le Raspberry Pi

Installation et exploitation de Localux sur le Pi, dans l'ordre d'une installation complète : carte SD et réseau, service Localux, Thread et Matter, accès à distance, puis sauvegarde et contrôles.

Les scripts de `scripts/` sont écrits pour PowerShell sous Windows. Ceux de `deploy/pi/` tournent sur le Pi, en Bash. Depuis Linux ou macOS, voir « Sans PowerShell » plus bas.

## Préparer la carte SD (une seule fois)

**Image utilisée** : Raspberry Pi OS Lite 64 bits « Trixie » du 2026-10-06 (liste officielle d'Imager). Son format de première configuration est `cloud-init` : les fichiers `user-data` (et, au besoin, `network-config`) se posent sur la partition de démarrage `bootfs`. L'empreinte SHA-256 de l'image décompressée doit être `b8a393dc1c3701450b5fffbfe74368a98fb6eab7415ce456cc0cead886ea8780`.

**Configuration appliquée** (modèle : [deploy/pi-user-data.example](../deploy/pi-user-data.example)) :

| Réglage | Valeur |
|---|---|
| Nom d'hôte | `localux` (joignable à `localux.local`) |
| Utilisateur | `pi`, **mot de passe verrouillé**, connexion SSH **par clé publique uniquement**, `sudo` sans mot de passe |
| Fuseau horaire | `Europe/Zurich` |
| Réseau | Ethernet en DHCP (pas de Wi-Fi) |
| Premier démarrage | installe `avahi-daemon` (nom `.local`) et active le service `ssh` ; **a besoin d'Internet** pour `apt` |

L'utilisateur `pi` est un compte d'administration, distinct de l'utilisateur système `localux` qui exécute le service.

**Faire soi-même avec Raspberry Pi Imager 2.x** (équivalent) : choisir *Raspberry Pi OS Lite (64-bit)*, puis personnaliser : nom d'hôte `localux`, utilisateur, SSH par clé publique (contenu de `%USERPROFILE%\.ssh\id_ed25519.pub` ; `ssh-keygen -t ed25519` si vous n'en avez pas), fuseau `Europe/Zurich`, pas de Wi-Fi.

Ensuite : insérez la carte, branchez le Pi en **Ethernet** puis sur le secteur. Le premier démarrage prend quelques minutes (agrandissement du système de fichiers, installation d'Avahi, redémarrage possible). Puis `ssh pi@localux.local` doit répondre. Sinon, cherchez son adresse IP dans l'interface de votre routeur.

**Si la connexion SSH échoue** : le mot de passe étant verrouillé, il n'y a pas de connexion au clavier. Vérifiez que le Pi est visible dans le routeur ; sinon, reflashez la carte. Une fois les ampoules appairées, reflasher efface leur appairage : restaurez ensuite une sauvegarde (section « Sauvegarde, restauration et bilan de santé »).

## Sans câble Ethernet : le Wi-Fi par la carte SD

Le compte `pi` n'a pas de mot de passe, donc pas de connexion au clavier. Sans câble, on règle le Wi-Fi depuis le PC, sur la carte SD. Le nom du réseau et le mot de passe sont saisis dans votre terminal. Ils ne vont ni dans Git ni dans un log.

1. Éteindre le Pi (débrancher l'alimentation), retirer la carte SD et la mettre dans le lecteur du PC.
2. `.\scripts\sd-wifi.ps1` : il trouve la partition de démarrage et vérifie que c'est la carte de Localux (`user-data`, nom d'hôte `localux`). Il demande ensuite chaque réseau. On peut en ajouter plusieurs, par exemple la box et le partage de connexion du téléphone. Pays par défaut : `CH` (`-Country`).
3. Éjecter la carte, la remettre dans le Pi, l'alimenter. Le Pi exécute une seule fois `localux-wifi.sh`, qui fait quatre choses :
   - il rétablit `cmdline.txt` ;
   - il écrit un profil NetworkManager par réseau (`/etc/NetworkManager/system-connections/localux-wifi-*.nmconnection`, droits 600) ;
   - il règle le pays Wi-Fi (`raspi-config nonint do_wifi_country`), ce qui débloque la radio ;
   - il s'efface puis redémarre le Pi (2 à 3 minutes au total).
4. Depuis un PC sur le même réseau Wi-Fi : `ssh pi@localux.local`.

Compte rendu sans secret : `localux-wifi.log` sur la partition de démarrage, lisible depuis le PC. **Annuler avant de démarrer le Pi** : remettre `cmdline.txt.avant-wifi` à la place de `cmdline.txt` et supprimer `localux-wifi.sh`.

Limites :

- Le Pi 3B n'a que le Wi-Fi 2,4 GHz.
- Les profils sont en WPA2 personnel (`wpa-psk`). Un réseau en WPA3 seul n'est pas pris en charge.
- Un SSID contenant « ; » est refusé.
- Le Wi-Fi et le Bluetooth du Pi 3B partagent la même puce, et Thread utilise aussi la bande 2,4 GHz. L'appairage BLE et Thread fonctionnent avec le Wi-Fi actif. La clé Thread décroche parfois, puis revient seule. La cause n'est pas connue.
- L'Ethernet reste prioritaire dès qu'un câble est branché (métrique 100 contre 600 pour le Wi-Fi).
- L'OTBR suit l'interface de la route par défaut (`otbr-configure.sh`).

## Changer de réseau Wi-Fi, Pi en marche

Pour un nouveau réseau (nouvelle box, déménagement), sans retirer la carte SD. Le mot de passe est saisi dans votre terminal. Il ne va ni dans Git, ni dans un log, ni dans une ligne de commande.

```powershell
.\scripts\pi-wifi.ps1 -Ssid <nom du réseau> -PiHost localux.<tailnet>.ts.net
```

1. Le profil est déposé sur le Pi par l'entrée standard de SSH (`/etc/NetworkManager/system-connections/localux-wifi-*.nmconnection`, droits 600). Il n'est pas encore en connexion automatique.
2. `deploy/pi/wifi-switch.sh` contrôle que le réseau est visible en 2,4 GHz et accepte WPA2, et que son canal est à 13 MHz au moins du canal Thread (le Pi émet à quelques centimètres de la clé). Il signale un signal faible. Un contrôle qui échoue retire le profil, et le Pi reste sur son réseau. Canal trop proche : régler la box sur le canal 1 ou sur un canal de 11 à 13, ou forcer avec `-Force`.
3. Le changement est confié à une tâche détachée sur le Pi (`localux-wifi-switch-*`), car la connexion SSH tombe avec l'ancien réseau. Si le Pi n'a pas d'accès Internet 90 s après, il revient au réseau d'avant et le nouveau profil est retiré. Sinon le profil passe en connexion automatique avec la priorité 10 (`-Priority`) : le Pi le préfère aux réseaux déjà connus, qui restent en secours.
4. L'outil attend le compte rendu du Pi et l'affiche (le Pi peut disparaître une minute). Le nom Tailscale répond avant et après le changement (application Tailscale ouverte sur le PC). `localux.local` ne répond que depuis un PC sur le même réseau que le Pi.

Compte rendu sans secret : `sudo journalctl -u 'localux-wifi-switch-*' -o cat`. Oublier un ancien réseau : `sudo nmcli connection delete <nom du profil>` (liste : `nmcli connection show`).

## Prérequis sur le Pi

- Raspberry Pi OS Lite 64 bits (Bookworm ou plus récent), SSH activé, accès réseau.
- Un utilisateur SSH avec `sudo` **sans mot de passe** (c'est le réglage par défaut de Raspberry Pi OS).
- L'heure doit être synchronisée (le Pi n'a pas d'horloge matérielle) : les certificats en dépendent. Le service déclare `After=time-sync.target`, **mais sur Raspberry Pi OS Trixie cette cible n'attend pas la vraie synchronisation** (`systemd-time-wait-sync` est désactivé) : le service démarre environ 30 s avant la première synchronisation NTP. C'est sans conséquence pour les certificats (l'horloge est restaurée par `systemd-timesyncd` et le service refuse une date antérieure à 2026-01-01). Les réveils vérifient eux-mêmes la synchronisation : ils ne se déclenchent que si le fichier `/run/systemd/timesync/synchronized` existe (`LOCALUX_REQUIRE_TIME_SYNC=true`, par défaut). Après une coupure de courant sans accès Internet, ils attendent donc la synchronisation.
- Le Pi doit avoir `curl` (présent par défaut) : le script s'en sert pour vérifier la santé du service.

## Installer ou mettre à jour

```powershell
.\scripts\deploy.ps1 -PiHost localux.local -User <utilisateur> -San localux.local
```

`-San` ne donne que des **noms** (`*.local`, `localhost`, `*.home.arpa`), appliqués à la première installation ou avec `-ForceEnv`. Les **adresses IPv4 privées** du Pi (Ethernet et Wi-Fi) sont ajoutées au certificat automatiquement (`LOCALUX_SAN_AUTO=true`, par défaut) : le service les relit toutes les 30 s et recharge le certificat sans coupure quand elles changent, par exemple après un déménagement sur un autre réseau ou un nouveau bail DHCP. La CA ne change pas : le téléphone n'a rien à réinstaller.

Le script compile, envoie le binaire par SCP, installe le service systemd, redémarre, vérifie `GET /api/health` et **revient tout seul à la version précédente** si le service ne répond pas. Ajoutez `-AcceptNewHostKey` à la toute première connexion SSH pour accepter la clé du Pi.

Ce qui est installé :

| Élément | Emplacement | Droits |
|---|---|---|
| Binaire | `/opt/localux/bin/localux` (version précédente : `localux.prev`) | root, 0755 |
| Service | `/etc/systemd/system/localux.service` | root, 0644 |
| Configuration | `/etc/localux/localux.env` (conservée aux mises à jour ; `-ForceEnv` pour la remplacer) | root:localux, 0640 |
| Jeton d'accès | `/etc/localux/token` (créé une fois, jamais affiché) | root:localux, 0640 |
| Données | `/var/lib/localux/` : certificats (`tls/`), base SQLite `localux.db` (pièces, scènes, réveils, exécutions en cours), magasin Matter `matter/` (voir « Ampoules Matter réelles ») | localux, 0750 |

Le service tourne sous l'utilisateur système `localux`, sans privilèges (voir `deploy/localux.service`).

Autres actions : `-Action status` (état, mémoire du processus, logs), `-Action logs` (suivi `journalctl`), `-Action rollback` (version précédente).

## Sans PowerShell (Linux, macOS)

La compilation ci-dessous est vérifiée sous Linux. L'envoi et l'installation font ce que fait `deploy.ps1`, mais n'ont pas encore été essayés depuis Linux.

```bash
cargo zigbuild --release --target aarch64-unknown-linux-gnu.2.36 -p localux-server --features matter,ble
PI=pi@localux.local
scp target/aarch64-unknown-linux-gnu/release/localux $PI:/tmp/localux.new
scp deploy/localux.service deploy/remote-install.sh $PI:/tmp/
scp deploy/localux.env.example $PI:/tmp/localux.env     # relire avant l'envoi
ssh $PI 'sudo bash /tmp/remote-install.sh install'
```

Un script de `deploy/pi/` se lance ainsi : `ssh $PI 'sudo bash -s' < deploy/pi/health-check.sh`. Exception : `install-otbr.sh`, à copier puis à lancer sans `sudo` (voir son en-tête).

## Lire le jeton d'accès

```powershell
ssh <utilisateur>@localux.local "sudo cat /etc/localux/token"
```

À saisir une fois dans l'interface (il reste dans le navigateur du téléphone). Ne le collez ni dans Git, ni dans un message.

## Installer la CA locale sur un téléphone Android

Le téléphone doit faire confiance à l'autorité de certification locale pour ouvrir `https://…` sans alerte et pour installer la PWA. Navigateur de référence : **Chrome**. Firefox pour Android ignore par défaut les CA installées dans Android (réglage caché *Use third party CA certificates*, Firefox 90 et suivants) et n'est ni testé ni pris en charge.

1. Sur le téléphone (même réseau), ouvrez `http://localux.local:8080` (ou `http://<adresse IP>:8080`).
2. Téléchargez le certificat (`ca.crt`).
3. *Paramètres → Sécurité et confidentialité → Plus de paramètres de sécurité → Chiffrement et identifiants → Installer un certificat → Certificat d'AC* (intitulés d'un téléphone Samsung, ils varient selon la marque et la version), puis choisissez le fichier.
4. Ouvrez `https://localux.local:8443` (ou l'adresse IP), saisissez le jeton, puis *Installer l'application* dans le menu de Chrome.

La CA est limitée par contraintes de noms à `*.local`, `localhost`, `*.home.arpa` et aux adresses IP privées : elle ne peut pas servir à usurper un site public. Sa clé reste sur le Pi (`/var/lib/localux/tls/ca.key`, lisible par le seul service).

**Raccourcis de l'icône** : un appui long sur l'icône de Localux propose « Tout éteindre » et « Tout allumer ». Sur une application déjà installée, ils n'apparaissent qu'après la mise à jour de son WebAPK par Chrome : au plus une vérification par jour, puis mise à jour une fois l'application fermée, le téléphone en charge et en Wi-Fi. Pour les avoir tout de suite : désinstaller l'application puis la réinstaller depuis Chrome (le jeton sera peut-être redemandé).

Si la résolution du nom `.local` échoue sur Android, utilisez l'adresse IP du Pi : elle est déjà dans le certificat. Réservez-la dans votre routeur pour qu'elle ne change pas d'un jour à l'autre (le certificat suivrait de toute façon, mais vos favoris non).

## Préparer le Pi pour Thread et Matter

Les scripts de [deploy/pi/](../deploy/pi/) s'exécutent depuis le PC par SSH avec `scripts\pi-run.ps1` (envoi en base64, exécution avec `sudo`), dans cet ordre. Ils sont rejouables. Sauf `flash-rcp.sh` avec `FLASH=oui`, ils ne flashent rien et n'appairent rien.

| Étape | Commande | Effet |
|---|---|---|
| Node.js | `.\scripts\pi-run.ps1 deploy\pi\install-node.sh` | Node v24.22.2 (binaire officiel nodejs.org, empreinte SHA-256 vérifiée) sous `/opt`, sans toucher au Node de Debian. |
| matterjs-server | `.\scripts\pi-run.ps1 deploy\pi\install-matterjs-server.sh` | Paquet npm `matter-server` 1.5.5 sous `/opt/matterjs-server` (347 Mo, 5 minutes sur Pi 3B), compte système `matterjs`. |
| Service matterjs-server | copier [deploy/matterjs-server.service](../deploy/matterjs-server.service) dans `/etc/systemd/system/` | Écoute **locale** seulement (127.0.0.1:5580), BLE par BlueZ (pas de plafond mémoire : le contrôleur mémoire des cgroups est désactivé sur Pi OS). **Non activé** : Localux n'en a pas besoin pour piloter les ampoules. Le paquet sert à fournir les certificats racines (`matter-trust.sh`), et le service reste un outil de comparaison. |
| Outil de flash de la clé | `.\scripts\pi-run.ps1 deploy\pi\install-silabs-flasher.sh` | `universal-silabs-flasher` 1.2.0 dans un venv et firmware RCP communautaire (voir ci-dessous), empreinte vérifiée. |
| OTBR | `.\scripts\pi-run.ps1 deploy\pi\install-otbr.sh -NoSudo -Background` | Compilation de `ot-br-posix` sur le Pi (plusieurs dizaines de minutes ; suivre `~/install-otbr.log` sur le Pi). |
| Réglage de l'OTBR | `.\scripts\pi-run.ps1 deploy\pi\otbr-configure.sh` | Unité systemd, choix de l'interface (Ethernet ou Wi-Fi), radio = clé USB. À faire après l'installation de l'OTBR. |
| Réseau Thread | flasher la clé (ci-dessous), `sudo systemctl start otbr-agent` sur le Pi, puis `.\scripts\pi-run.ps1 deploy\pi\thread-form.sh` | Forme le réseau Thread, une seule fois. La clé réseau n'est jamais affichée. |

**Bluetooth du Pi.** Au premier démarrage, l'adaptateur est bloqué logiciellement. Débloquer : `sudo rfkill unblock bluetooth` puis `bluetoothctl power on`. `systemd-rfkill` conserve l'état au redémarrage.

**Flasher la ZBDongle-E (clé branchée).** D'abord la sonde, en lecture seule :

```powershell
.\scripts\pi-run.ps1 deploy\pi\flash-rcp.sh
```

Puis, une fois le résultat de la sonde lu, le flash : `.\scripts\pi-run.ps1 deploy\pi\flash-rcp.sh -Env FLASH=oui`. Firmware : `zbdonglee_openthread_rcp_2.5.3.0_GitHub-1fceb225b_gsdk_2024.6.3_no_flow_460800.gbl` (release `20250627` de `darkxst/silabs-firmware-builder`, SHA-256 `c949a49b…cf4e`, 460800 bauds sans contrôle de flux).

## Ampoules Matter réelles (backend `matter`)

Localux pilote lui-même les ampoules : la bibliothèque `matter-controller` tourne dans le processus `localux`. `matterjs-server` reste arrêté et désactivé.

**Compilation.** `scripts\build-arm64.ps1` inclut par défaut les fonctionnalités `matter` (pilotage) et `ble` (appairage) ; `-Features ''` donne un binaire avec l'adaptateur simulé seul. Les tests et la compilation Windows n'en ont pas besoin (`cargo clippy -p localux-server --features matter` vérifie le code Matter sur le PC).

**Configuration** (`/etc/localux/localux.env`) :

| Variable | Valeur | Rôle |
|---|---|---|
| `LOCALUX_BACKEND` | `matter` | Vraies ampoules (`sim` : ampoules simulées). |
| `LOCALUX_MATTER_STARTUP` | `off` | Comportement des lampes au retour du courant, écrit sur chaque ampoule au démarrage du service : `off` (valeur du modèle), `previous`, `on`, `keep`. |
| `LOCALUX_MATTER_DIR` | `/var/lib/localux/matter` (défaut) | `controller.bin` (fabric et appareils : **secret**, droits 0600, compte `localux`), `paa/` et `cd/` (certificats racines publics), `devices.json` et `accessories.json` (descriptions relevées des lampes, des boutons et capteurs, pour démarrer sans attendre le réseau). |

**Certificats racines** (nécessaires pour appairer, pas pour piloter), extraits de l'instantané DCL de matter.js :

```powershell
.\scripts\pi-run.ps1 deploy\pi\matter-trust.sh
```

**Appairer une nouvelle ampoule.** Ampoule neuve, alimentée, à quelques mètres du Pi ; une ampoule retirée d'un autre contrôleur se remet seule en mode appairage. Le code (QR `MT:…` ou 11 chiffres) se saisit **sur le Pi**, masqué. Il ne va ni dans Git ni dans un log. Le service est arrêté pendant l'appairage (un seul contrôleur par identité) :

```bash
ssh pi@localux.local
sudo systemctl stop localux
read -rs MATTER_CODE && export MATTER_CODE     # coller le code puis Entrée : rien ne s'affiche
sudo -E /opt/localux/bin/localux matter commission --label "Salon"
unset MATTER_CODE
sudo systemctl start localux
```

Compter une vingtaine de secondes par ampoule. `sudo /opt/localux/bin/localux matter list` (service arrêté) liste les appareils appairés. Le jeu de données Thread est lu par `ot-ctl` et n'est jamais affiché.

**Appairer un bouton ou un capteur d'air** (**jamais essayé sur du vrai matériel**). Même commande, avec le code de l'appareil. Localux reconnaît seul s'il s'agit d'une lampe, d'un bouton ou d'un capteur ; l'appareil peut s'afficher quelques secondes comme une lampe « Déconnectée », le temps d'être lu. Une télécommande dort presque toujours : appuyer dessus juste avant et pendant l'appairage. Ensuite, dans l'application : *Réglages → Boutons et capteurs*, choisir l'action de chaque appui ; un appui sur la télécommande éclaire sa ligne à l'écran.

À vérifier au premier essai, dans l'ordre :

1. `journalctl -u localux -f` : « accessoire décrit », puis « accessoire suivi » ;
2. chaque appui donne une seule ligne « appui », avec le bon bouton et le bon type ;
3. délai entre l'appui et l'extinction, lampes allumées ;
4. après un redémarrage du service, les anciens appuis sont « ignorés » et aucune lampe ne change ;
5. le lendemain, sans y avoir touché, le premier appui agit encore (perte d'abonnement signalée par des utilisateurs de Home Assistant).

**« bluetooth adapter unavailable (no adapters) ».** Le Bluetooth du Pi 3B (liaison série) rate parfois son initialisation au démarrage (`command 0x0c14 tx timeout` dans `dmesg`). Sans effet sur le pilotage (Thread), mais l'appairage est impossible. Réinitialiser le pilote sans redémarrer :

```bash
dev=$(basename "$(readlink -f /sys/class/bluetooth/hci0/device)")
echo "$dev" | sudo tee /sys/bus/serial/drivers/hci_uart_bcm/unbind
sleep 2; echo "$dev" | sudo tee /sys/bus/serial/drivers/hci_uart_bcm/bind
bluetoothctl show | grep Powered     # Powered: yes
```

**Après un redémarrage du Pi**, le premier échange avec une ampoule prend environ 15 s (réseau Thread qui repart) ; ensuite, les commandes répondent en quelques dizaines de millisecondes.

## Contrôler la PWA servie par le Pi, depuis le PC

`scripts/pwa-check.mjs` ouvre l'interface dans Edge ou Chrome, avec un profil jetable, et pilote les pièces, les scènes, les réveils, un couvre-feu et les raccourcis de l'icône : 47 contrôles avec les ampoules simulées. Avec les vraies, ceux qui simulent une coupure, un bouton, un capteur ou un téléphone sont sautés. **Les vraies lampes s'éteignent et s'allument pendant l'essai.** Ce qu'il crée (préfixe « Contrôle ») est supprimé à la fin.

Le navigateur n'accepte que la clé du serveur du Pi, vérifiée d'abord contre la CA du Pi. Le magasin de certificats de Windows n'est pas modifié. Cet essai ne remplace pas celui du téléphone : installation de la CA sous Android, résolution de `.local`, bouton d'installation de Chrome.

Pour un autre navigateur, dans une fenêtre visible : `$env:LOCALUX_EDGE = 'C:\Program Files\Google\Chrome\Application\chrome.exe'; $env:LOCALUX_VISIBLE = '1'`.

```powershell
# <ip> : adresse locale du Pi, donnée par « ssh pi@localux.local hostname -I » (elle change avec le réseau).
curl.exe -o ca.crt http://<ip>:8080/ca.crt
$env:LOCALUX_TOKEN = (ssh pi@localux.local "sudo cat /etc/localux/token").Trim()
node scripts\pwa-check.mjs $env:TEMP https://<ip>:8443/ ca.crt
Remove-Item Env:LOCALUX_TOKEN
```

## Accès à distance par Tailscale

Pour piloter Localux et maintenir le Pi depuis n'importe où, sans rien publier sur Internet. Le Pi rejoint votre tailnet, avec l'étiquette `tag:localux`.

- **Localux** est publié par `tailscale serve` à `https://localux.<tailnet>.ts.net`, avec un certificat Let's Encrypt fourni par Tailscale. Le jeton reste exigé.
- **SSH** passe par le même nom.
- **L'accès local** ne change pas.

**L'installation se fait sur place**, PC sur le réseau du Pi : avant elle, le Pi n'est joignable que par ce réseau. Dans l'ordre :

```powershell
# 0. Version de Localux avec le manifeste « Localux distant », puis relevé de référence.
.\scripts\deploy.ps1 -PiHost localux.local -User pi
.\scripts\remote-access.ps1 snapshot

# 1. (Console Tailscale) politique d'accès : voir ci-dessous.

# 2. Installation de Tailscale, sans connexion.
.\scripts\remote-access.ps1 install

# 3. (Dans « ssh pi@localux.local ») connexion au tailnet, puis ouvrir le lien affiché.
#    Ce lien vaut accès au tailnet : ne le coller nulle part.
#    sudo tailscale up --accept-dns=false --advertise-tags=tag:localux
#    Tailnet Lock activé : le Pi reste bloqué (« LOCKED OUT ») tant qu'un appareil de confiance ne l'a pas signé.
#    « tailscale lock status » sur le Pi affiche la commande « tailscale lock sign nodekey:… tlpub:… » (clés
#    publiques) : la lancer sur un appareil de confiance, ou signer le Pi depuis la console.
#    Connexion interrompue avant la fin : supprimer la machine « localux » dans la console avant de recommencer,
#    sinon le tailnet verrouillé refuse un nouvel enregistrement.

# 3 bis. Wi-Fi du Pi 3B : économie d'énergie coupée et chien de garde de la puce et de la connexion.
.\scripts\pi-run.ps1 deploy\pi\wifi-hardening.sh
bash scripts/wifi-watchdog-check.sh        # décisions du chien de garde, en simulation

# 3 ter. Journal système gardé sur la carte SD, 50 Mo au plus : la cause d'une panne reste lisible après
#    un redémarrage (« journalctl -b -1 » pour le démarrage précédent).
.\scripts\pi-run.ps1 deploy\pi\journal-persistent.sh

# 4. Publication de Localux dans le tailnet.
.\scripts\remote-access.ps1 serve

# 5. SSH par le tailnet : clé d'hôte enregistrée seulement si elle est identique à celle vue sur le réseau local.
.\scripts\remote-access.ps1 trust-host -TailnetHost localux.<tailnet>.ts.net

# 6. Contrôles par le tailnet.
.\scripts\remote-access.ps1 check -TailnetHost localux.<tailnet>.ts.net
.\scripts\pi-run.ps1 deploy\pi\tailnet-isolation.sh -NoSudo -Env TARGETS=<ip-tailscale-autre-appareil>:22
$env:LOCALUX_TOKEN = (ssh pi@localux.local "sudo cat /etc/localux/token").Trim()
node scripts\pwa-check.mjs $env:TEMP https://localux.<tailnet>.ts.net/
Remove-Item Env:LOCALUX_TOKEN
.\scripts\remote-access.ps1 snapshot      # relevé après, à comparer au relevé de référence
```

**Politique d'accès.** À ajouter à la politique existante du tailnet, sans toucher au reste.

```json
"tagOwners": { "tag:localux": ["<votre-adresse>"] },
"grants": [
  { "src": ["<votre-adresse>"], "dst": ["tag:localux"], "ip": ["tcp:443", "tcp:22"] }
]
```

- **Si la politique contient une règle qui ouvre tout** (`*` vers `*`), y remplacer `*` par `autogroup:member` en source **et** en destination. Les appareils des utilisateurs continuent de se joindre entre eux comme avant. Le Pi étiqueté n'est plus joignable que par la règle ci-dessus, et ne joint plus personne.
- **Si d'autres appareils étiquetés étaient joints par cette règle** (par exemple une télé), garder leur étiquette en destination : `"dst": ["autogroup:member", "tag:…"]`. Sans routeur de sous-réseau ni nœud de sortie dans le tailnet, c'est exactement ce que `*` permettait, moins le Pi.
- Tailscale rejoue les `tests` de la politique à l'enregistrement : une règle qui casserait un accès testé est refusée.
- La commande `tailnet-isolation.sh` de l'étape 6 vérifie ce dernier point.

**Téléphone :**

1. Wi-Fi coupé, application Tailscale active : ouvrir `https://localux.<tailnet>.ts.net` dans Chrome.
2. Saisir le jeton, puis *Installer l'application*. Elle s'installe sous le nom **« Localux distant »** et affiche le repère « À distance ».
3. L'application locale reste le secours si Internet manque.

**Avant de repartir :**

1. Redémarrage à distance : `ssh pi@localux.<tailnet>.ts.net sudo reboot`, puis refaire `check`.
2. Coupure de courant : débrancher puis rebrancher le Pi, puis refaire `check`.
3. Dans la console Tailscale, le Pi doit indiquer *Expiry disabled*.

**Ensuite, de n'importe où :**

- `.\scripts\deploy.ps1 -PiHost localux.<tailnet>.ts.net -User pi`
- `.\scripts\pi-run.ps1 … -PiHost localux.<tailnet>.ts.net`

**Retour arrière : sur place.**

1. `sudo tailscale serve reset`, `sudo tailscale logout`, `sudo apt-get purge tailscale`.
2. Supprimer `/etc/apt/sources.list.d/tailscale.list`, `/usr/share/keyrings/tailscale-archive-keyring.gpg` et `/var/lib/tailscale`, qui contient la clé privée du nœud.
3. Retirer le Pi et les lignes ajoutées de la console Tailscale.

## Sauvegarde, restauration et bilan de santé

La sauvegarde contient tout ce qui évite de réappairer les ampoules si la carte SD meurt : base, CA et certificat TLS, magasin Matter (`controller.bin`), `/etc/localux` (configuration, jeton), réglages et jeu de données Thread. **Elle est secrète** : jamais dans Git, jamais partagée.

```powershell
# Sauvegarde, service en marche : archive dans $HOME\Localux-sauvegardes (dossier réservé à l'utilisateur
# Windows), empreinte vérifiée, supprimée du Pi. À refaire après chaque appairage ou changement important.
.\scripts\backup.ps1

# Restauration : manifeste vérifié, Localux et Thread arrêtés quelques secondes, état précédent gardé dans
# /var/backups/localux sur le Pi, retour automatique si Localux ne répond plus. Lampes de retour en ~35 s.
.\scripts\backup.ps1 -Restore "$HOME\Localux-sauvegardes\localux-sauvegarde-AAAAMMJJ-HHMMSS.tar.gz"

# Bilan après une coupure de courant ou un redémarrage (lecture seule) : services, heure, API, lampes,
# intégrité de la base, Thread, erreurs de la carte SD.
.\scripts\pi-run.ps1 deploy\pi\health-check.sh

# Diagnostic d’une lampe qui n’obéit pas : attributs relus à l’instant sur l’ampoule. Sur le Pi :
#   sudo cat /etc/localux/token | sed 's/^/Authorization: Bearer /' | curl -sk -H @- https://127.0.0.1:8443/api/devices/<id>/inspect
```

- Copier aussi les archives sur un support séparé du PC.
- Sur une carte SD neuve (non essayé) : installer le Pi comme au premier jour (Localux, OTBR, `otbr-configure.sh`), puis restaurer. L'adresse de la clé RCP et le nom du Pi doivent rester les mêmes.

## Essayer la PWA depuis le PC, avec des ampoules simulées

Pour essayer l'installation de la CA et de la PWA sur un téléphone sans toucher au Pi, lancez Localux (adaptateur simulé) sur le PC :

```powershell
.\scripts\lan-test.ps1
```

Le script écoute sur le réseau local avec un jeton d'accès (fichier `data\token`, jamais affiché), puis indique les adresses à ouvrir sur le téléphone. Windows demandera d'autoriser le pare-feu : choisissez **Réseaux privés** uniquement. Arrêt : Ctrl+C. Après le test, supprimez du téléphone la CA de test (*Paramètres → Sécurité → Chiffrement et identifiants → Identifiants de confiance*, onglet *Utilisateur*) : le Pi aura sa propre CA.

## Retour arrière et désinstallation

- Version précédente : `.\scripts\deploy.ps1 -Action rollback -PiHost … -User …`
- Désinstallation complète :
  ```bash
  sudo systemctl disable --now localux
  sudo rm /etc/systemd/system/localux.service && sudo systemctl daemon-reload
  sudo rm -r /opt/localux /etc/localux /var/lib/localux
  sudo userdel localux
  ```
  Supprimer `/var/lib/localux` efface la CA : le téléphone devra réinstaller le nouveau certificat.
