# Transport des commandes

Comment une commande va du téléphone à l'ampoule, ce qui se passe quand quelque chose échoue, et ce que Localux ne peut pas garantir.

## Chemin unique

```mermaid
flowchart LR
  P[Téléphone : regroupement des curseurs] --> H[API : validation et identifiant]
  H --> J[Journal SQLite des intentions manuelles]
  J --> Q[Registre par ampoule : dernière volonté par attribut]
  S[Scènes et réveils : calendrier persistant] --> Q
  Q --> W[Un travailleur par ampoule]
  W --> M[Une commande Matter à la fois, espacées]
  M --> A[Accusé de réception]
  A --> R[Lecture de l'état rapporté]
```

`commands.rs` est le seul passage des commandes applicatives vers le backend. Les commandes de pièce sont lancées indépendamment pour chaque lampe : une E14 muette ne retarde plus l'envoi à l'E27. Un lot (marche, couleur, luminosité…) ne se mélange pas aux autres lots de cette lampe ; ses instructions qu'une demande plus récente reprend ne partent pas. La planification des scènes reste dans `engine.rs` ; le transport et ses reprises sont dans `commands.rs`.

Une demande dont tous les effets sont repris par des demandes plus récentes sort du registre avant d'être envoyée. Il reste donc au plus trois demandes manuelles en attente par lampe (marche, luminosité, couleur), sans limite à fixer ni refus.

## Contrat d'admission et de livraison

| Situation | Comportement |
|---|---|
| Réglages successifs d'un curseur | Le téléphone fusionne les valeurs pas encore soumises ; la dernière valeur d'une propriété l'emporte. Le serveur fait de même avec les demandes de tous les clients. |
| Demande sans réponse après 1 s, et une plus récente attend | Le téléphone envoie la nouvelle sans attendre. Elle reprend les réglages de la précédente ; une extinction part seule. L'en-tête `Replaces-Keys` donne les identifiants des demandes doublées (64 au plus). |
| Demande doublée qui arrive en retard | HTTP 409 `command_superseded`, rien n'est envoyé à la lampe. Le téléphone n'affiche pas d'erreur. |
| Demande manuelle admise | Identité, contenu normalisé et échéance sont écrits dans SQLite avant le premier envoi. Aucun `await` ne sépare cette écriture de l'envoi au travailleur. |
| Réponse HTTP perdue | La commande admise continue. Le téléphone réessaie une seule fois avec le même `Idempotency-Key`. |
| Même identifiant, même lampe et mêmes instructions | Le serveur retrouve le résultat ou attend le traitement existant, sans nouvel envoi ni nouvelle préemption de scène. Une admission concurrente encore en préparation répond temporairement `queue_full`. |
| Même identifiant, contenu différent | HTTP 409 `idempotency_conflict`. |
| File pleine | N'existe plus pour une demande manuelle. Seules les étapes de scène en attente sont limitées, à 16 par lampe. |
| Demande remplacée en attente | Elle finit `superseded` dans la même transaction que l'admission de la nouvelle. Une extinction remplace toutes les demandes plus anciennes. Un réglage remplace celles qui ne fixent rien d'autre que lui. |
| Commande en vol devenue inutile | Elle n'a plus que 1 s depuis son départ pour être accusée, puis la suivante part. |
| Commande abandonnée sans accusé | La bibliothèque Matter l'oublie ([copie modifiée](../vendor/matter-controller/LOCALUX.md)). Un message déjà dans le réseau peut encore arriver : 5 s plus tard, les dernières commandes accusées qu'il a pu défaire sont répétées une fois. |
| Lampe momentanément injoignable | Nouveaux essais jusqu'à l'échéance de 30 s ; trois au plus si l'échec est explicite, avec attente croissante. Un refus définitif n'est pas réessayé. |
| Délai de validité dépassé | `expired` ; aucun nouvel envoi. Les messages déjà partis dans le réseau ne peuvent pas être rappelés. |
| Redémarrage | Reprise des demandes manuelles inachevées et encore valides, uniquement avec une heure fiable. Une horloge revenue en arrière ou non synchronisée entraîne leur expiration conservatrice. |
| Étape de scène annulée | Même en vol, elle est abandonnée sans effet sur les demandes manuelles ; le calendrier courant détermine les étapes utiles. |
| Échec de lecture après un ACK | L'ordre accepté n'est pas renvoyé. Le résultat reste `acknowledged`, avec `state_read: false`. |

Paramètres, dans `QueueConfig` :

| Paramètre | Valeur | Raison |
|---|---|---|
| `spacing` | 100 ms | Écart entre deux commandes d'une même lampe |
| `first_attempt` | 6 s | Une lampe redémarrée ne répond plus sur l'ancienne session : l'abandon en fait ouvrir une neuve |
| `attempt_timeout` | 20 s | Essais suivants ; une première connexion a pris 15 s sur un Pi 3B |
| `grace` | 1 s | Accusé médian de 0,13 s : au-delà, le message est perdu |
| `drain` | 5 s | Durée de vie supposée d'un message abandonné (valeurs par défaut d'OpenThread, **non mesurée**) |
| `attempts`, `retry_delay` | 3, puis 1 s et 2 s | Échecs explicites |
| `lifetime` | 30 s | Validité d'une demande, attente comprise |
| `scene_lifetime` | 5 s | Validité d'une étape de scène ; sa transition est raccourcie du retard réel |

Le téléphone limite chaque requête à 40 s (le flux d'événements n'est coupé qu'après 40 s de silence) et effectue au maximum une nouvelle tentative réseau. HTTP 200 est émis après l'ACK de la lampe et son enregistrement durable. La relecture d'état suit, dans le même travailleur, avec une limite totale de 5 s et une seconde tentative après 250 ms en cas d'indisponibilité transitoire ; elle s'interrompt dès qu'une demande attend ; elle est publiée par SSE et dans le journal. Les setters déjà acceptés ne sont pas renvoyés. Tant que la lecture n'a pas réussi, `state_read` reste faux et l'interface indique « État à confirmer ». L'ACK ne certifie ni cette relecture ni l'effet physique d'une ampoule.

## Durabilité et limites

Le journal SQLite est en WAL, `synchronous=FULL`, pour synchroniser les transactions admises avec le stockage ; voir le [contrat SQLite](https://www.sqlite.org/pragma.html#pragma_synchronous). Coût mesuré sur le Pi le 2027-01-01, sur 80 écritures : 16,1 ms en médiane, 35,7 ms au plus. Les étapes de scène ne sont pas journalisées une par une : leurs définitions et leur position de reprise existaient déjà en base.

La reprise offre une livraison **au moins une fois**, pas une exécution exactement une fois. Une coupure entre l'ACK Matter et l'enregistrement du résultat peut rejouer le même setter. Les seules instructions utilisées fixent une valeur absolue ; aucun `toggle` n'est rejoué. Une transition rejouée peut recommencer sa durée. Une carte défaillante ou un stockage qui ne respecte pas la synchronisation ne peut pas recevoir de garantie absolue de conservation.

L'historique terminal est purgé à l'admission pour conserver les 256 derniers résultats, plus les demandes en cours. La déduplication couvre cet historique conservé. Les identifiants ne sont pas des identifiants d'appairage ou de fabric. Les endpoints sont protégés par le même jeton que les appareils :

- `GET /api/commands` : les 100 dernières demandes ;
- `GET /api/commands/{id}` : une demande conservée ;
- champs utiles : `phase`, `attempts`, `created_ms`, `expires_ms`, `state_read`, `result`, `error` ;
- chaque vue d'appareil comporte aussi `delivery`, la dernière demande manuelle connue, jusqu'à une minute après son échéance.

L'interface affiche « Envoi… », « État à confirmer » ou « Commande non aboutie » ; ces deux derniers messages s'effacent après une minute ou dès que l'état de la lampe change. L'adaptateur Matter ne remplace plus l'état rapporté par l'état demandé après un simple ACK. Une lecture Matter reste une déclaration de l'ampoule, pas une mesure de sa lumière. Si le micrologiciel rapporte un état faux, le logiciel ne peut pas constater seul l'effet physique.

## Vérification

```powershell
cargo test --workspace --locked
lean -DwarningAsError=true docs/preuve/File.lean
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p localux-server --features matter --all-targets -- -D warnings
node --test scripts/command-transport-check.mjs
.\scripts\build-arm64.ps1
```

Les essais aléatoires de la file et leurs résultats sont dans [THEORIE-FILE.md](THEORIE-FILE.md), § 7.

Les autres tests utilisent des délais, pertes et refus injectés : lots concurrents de sources différentes, indépendance E14/E27, réponse HTTP perdue, déduplication, délais et reprises bornés, extinction prioritaire, scène annulée, ACK sans changement physique, lecture d'état en échec, reprise sur disque, horloge non fiable, rejeu HTTP pendant une nouvelle scène. La migration d'une base ancienne est aussi vérifiée. Les tests du téléphone vérifient les curseurs, l'extinction en attente après un échec, la demande qui en double une autre et la conservation de l'identifiant lors d'une réponse perdue ou tronquée.

## Mesures

Relevé du 2026-11-04 sur un Raspberry Pi 3B, avec une ampoule KAJPLATS E14 et une E27 : 25 contrôles réussis par l'API, accusés de réception isolés en 123 ms et 128 ms (médianes). Ces contrôles lisent l'état rapporté par les ampoules, ils n'observent pas la lumière. Un dépassement de délai radio a été vu pendant l'essai.

Relevé du 2027-01-01 avec la version 1.3.1, sur les deux mêmes ampoules, en redemandant la luminosité qu'elles avaient déjà. Le délai va de la demande à la réponse de l'API, appelée depuis le Pi.

| Essai | E14 | E27 |
|---|---|---|
| 12 commandes isolées, médiane | 175 ms | 113 ms |
| 12 commandes isolées, maximum | 602 ms | 242 ms |
| Rafale de 20 réglages | 2 envoyés, 18 remplacés | 3 envoyés, 17 remplacés |
| Demande doublée qui arrive en retard | refusée (409) | refusée (409) |

Aucune perte de message n'a été provoquée sur les vraies ampoules. L'essai d'une lampe dont on coupe le courant reste à faire.

## Mise à jour d'une installation

Sauvegarder d'abord la base et les identités (`scripts/backup.ps1`). La migration ajoute la table `commands` sans transformer les autres. Un ancien binaire lit encore les pièces, les scènes et les réveils, et ignore ce journal.
