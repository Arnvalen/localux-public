# Transport des commandes

Comment une commande va du téléphone à l'ampoule, ce qui se passe quand quelque chose échoue, et ce que Localux ne peut pas garantir.

## Chemin unique

```mermaid
flowchart LR
  P[Téléphone : regroupement des curseurs] --> H[API : validation et identifiant]
  H --> J[Journal SQLite des intentions manuelles]
  J --> Q[File bornée par ampoule]
  S[Scènes et réveils : calendrier persistant] --> Q
  Q --> W[Un travailleur par ampoule]
  W --> M[Commandes Matter ordonnées et espacées]
  M --> A[Accusé de réception]
  A --> R[Lecture de l'état rapporté]
```

`commands.rs` est le seul passage des commandes applicatives vers le backend. Les commandes de pièce sont lancées indépendamment pour chaque lampe : une E14 muette ne retarde plus l'envoi à l'E27. Un lot (marche, couleur, luminosité…) reste indivisible par rapport aux autres lots de cette lampe. La planification des scènes reste dans `engine.rs` ; le transport et ses reprises sont dans `commands.rs`.

La file utilise les canaux bornés et les réservations de capacité de [Tokio](https://tokio.rs/tokio/tutorial/channels). Une réservation et un sémaphore couvrent également les lots temporairement sortis du canal par le travailleur, pour que le regroupement ne rende pas la mémoire non bornée.

## Contrat d'admission et de livraison

| Situation | Comportement |
|---|---|
| Réglages successifs d'un curseur | Le téléphone fusionne les valeurs pas encore soumises ; la dernière valeur d'une propriété l'emporte. Ce regroupement est intentionnel. |
| Demande manuelle admise | Identité, contenu normalisé et échéance sont écrits dans SQLite avant le premier envoi. Aucun `await` ne sépare cette écriture de l'envoi au travailleur. |
| Réponse HTTP perdue | La commande admise continue. Le téléphone réessaie une seule fois avec le même `Idempotency-Key`. |
| Même identifiant, même lampe et mêmes instructions | Le serveur retrouve le résultat ou attend le traitement existant, sans nouvel envoi ni nouvelle préemption de scène. Une admission concurrente encore en préparation répond temporairement `queue_full`. |
| Même identifiant, contenu différent | HTTP 409 `idempotency_conflict`. |
| File pleine | HTTP 503 `queue_full`, `Retry-After: 1`. La demande n'est pas journalisée comme acceptée et la scène n'est pas interrompue. |
| Extinction en attente | Après le lot déjà en vol, elle remplace les lots plus anciens encore en attente. Ceux-ci finissent explicitement `superseded`. Les demandes postérieures à l'extinction conservent leur ordre. |
| Lampe momentanément injoignable | Reprises bornées avec attente croissante. Un refus définitif n'est pas réessayé. |
| Délai de validité dépassé | `expired` ; aucun nouvel envoi. Les messages déjà partis dans le réseau ne peuvent pas être rappelés. |
| Redémarrage | Reprise des demandes manuelles inachevées et encore valides, uniquement avec une heure fiable. Une horloge revenue en arrière ou non synchronisée entraîne leur expiration conservatrice. |
| Étape de scène annulée avant envoi | Elle est abandonnée sans effet sur les demandes manuelles ; le calendrier courant détermine les étapes utiles. |
| Échec de lecture après un ACK | L'ordre accepté n'est pas renvoyé. Le résultat reste `acknowledged`, avec `state_read: false`. |

Paramètres, dans `QueueConfig` : **16 lots en attente et un lot actif au maximum par ampoule**, 100 ms entre les invocations, 20 s au maximum par tentative manuelle, 3 tentatives par instruction manuelle, attentes de reprise de 500 ms puis 1 s, validité totale de 30 s. Une étape de scène reste limitée à 5 s. Le délai de validité inclut l'attente dans la file et borne aussi les tentatives : une tentative lente peut donc consommer l'essentiel de cette fenêtre. Le plafond manuel tient compte de la première connexion après un redémarrage, qui prend environ 15 s sur un Pi 3B. Le calendrier des scènes raccourcit leurs transitions en fonction du retard réel.

Le téléphone limite chaque requête à 40 s (le flux d'événements n'est coupé qu'après 40 s de silence) et effectue au maximum une nouvelle tentative réseau. HTTP 200 est émis après l'ACK de la lampe et son enregistrement durable. La relecture d'état suit, dans le même travailleur, avec une limite totale de 5 s et une seconde tentative après 250 ms en cas d'indisponibilité transitoire ; elle est publiée par SSE et dans le journal. Les setters déjà acceptés ne sont pas renvoyés. Tant que la lecture n'a pas réussi, `state_read` reste faux et l'interface indique « État à confirmer ». L'ACK ne certifie ni cette relecture ni l'effet physique d'une ampoule.

## Durabilité et limites

Le journal SQLite est en WAL, `synchronous=FULL`, pour synchroniser les transactions admises avec le stockage ; voir le [contrat SQLite](https://www.sqlite.org/pragma.html#pragma_synchronous). Cela augmente les écritures et peut augmenter la latence sur carte SD. Ce coût n'a pas été mesuré. Les étapes de scène ne sont pas journalisées une par une : leurs définitions et leur position de reprise existaient déjà en base.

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
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p localux-server --features matter --all-targets -- -D warnings
node --test scripts/command-transport-check.mjs
.\scripts\build-arm64.ps1
```

Les tests utilisent des délais, pertes et refus injectés : lots concurrents de sources différentes, indépendance E14/E27, saturation sans admission, réponse HTTP perdue, déduplication, délais et reprises bornés, extinction prioritaire, scène annulée, ACK sans changement physique, lecture d'état en échec, reprise sur disque, horloge non fiable, rejeu HTTP pendant une nouvelle scène. La migration d'une base ancienne est aussi vérifiée. Les tests du téléphone vérifient les curseurs, l'extinction en attente après un échec et la conservation de l'identifiant lors d'une réponse perdue ou tronquée.

## Mesures

Relevé du 2026-11-04 sur un Raspberry Pi 3B, avec une ampoule KAJPLATS E14 et une E27 : 25 contrôles réussis par l'API, accusés de réception isolés en 123 ms et 128 ms (médianes). Ces contrôles lisent l'état rapporté par les ampoules, ils n'observent pas la lumière. Un dépassement de délai radio a été vu pendant l'essai.

## Mise à jour d'une installation

Sauvegarder d'abord la base et les identités (`scripts/backup.ps1`). La migration ajoute la table `commands` sans transformer les autres. Un ancien binaire lit encore les pièces, les scènes et les réveils, et ignore ce journal.
