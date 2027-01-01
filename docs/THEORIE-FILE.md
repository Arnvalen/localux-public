# Théorie de la file de commandes

Ce document décrit un modèle de la file, énonce ce qu'elle garantit et en donne les preuves. Le contrat pratique est dans [NETWORK-COMMANDS.md](NETWORK-COMMANDS.md), le code dans `crates/localux-server/src/commands.rs`.

**Résultat.** Sous les hypothèses H1 à H5, la lampe finit dans l'état de la dernière commande accusée, aucune demande n'est refusée faute de place, et aucune file en ligne ne garantit une attente plus courte au pire cas. Les preuves portent sur le modèle ; le code y est relié par des essais, pas par une preuve (§ 7).

| | Énoncé | Preuve |
|---|---|---|
| T1 | Au plus trois demandes manuelles attendent, et aucune n'est refusée | Lean |
| T2 | Supprimer les demandes remplacées ne change pas l'état final | Lean |
| T3 | À la dernière commande accusée, sans message à craindre, la lampe est dans l'état voulu | Lean |
| T4 | Jamais bloqué ; délai borné d'une extinction | Lean ; borne sur papier et essais |
| T5 | Attente d'un réglage inférieure à un cycle, et personne ne garantit mieux | Lean |
| T6 | Aucune demande envoyée n'est superflue | Lean |

Les preuves Lean 4 sont dans [`preuve/File.lean`](preuve/File.lean), sans bibliothèque, sans axiome ajouté et sans `sorry`.

## 1. Hypothèses

| | Hypothèse | Statut |
|---|---|---|
| H1 | Une demande journalisée survit à un arrêt brutal | SQLite en WAL, `synchronous=FULL` ; suppose une carte SD qui respecte la synchronisation |
| H2 | Un message abandonné arrive dans les `D` = 5 s, ou jamais | Valeurs par défaut d'OpenThread : 3 s de recherche d'adresse et 2 s de réassemblage. **Non mesuré sur le réseau réel** |
| H3 | Un accusé veut dire que la lampe a exécuté la commande ; une session n'exécute pas deux fois le même message | Protocole Matter. Un micrologiciel défaillant y échapperait |
| H4 | La lampe répond à l'un des trois essais de la répétition de clôture (§ 3) | Sinon, l'écart est journalisé, pas corrigé |
| H5 | Pas d'arrêt brutal pendant qu'une commande accusée attend sa répétition, et au moins `D` entre l'arrêt et la reprise | `RestartSec=5` après un plantage ; un redémarrage demandé à la main n'attend pas |

Les pertes, retards, doublons, désordres et redémarrages de lampe sont permis, en nombre quelconque.

## 2. Le registre

Une lampe a trois attributs : $K=\{\text{marche},\text{luminosité},\text{couleur}\}$. Une demande $d$ a deux portées, avec $\varnothing\neq W(d)\subseteq C(d)\subseteq K$ :

- $W(d)$, ce qu'elle **écrit** ;
- $C(d)$, ce qu'elle **annule** dans les demandes plus anciennes.

| Commande | $W$ | $C$ |
|---|---|---|
| Allumer | marche | marche |
| Luminosité > 0 | marche, luminosité | marche, luminosité |
| Couleur ou blanc | couleur | couleur |
| **Éteindre** (ou luminosité 0) | marche | **tout** |

À l'arrivée de $d$, le registre est parcouru de la demande la plus récente à la plus ancienne. Une demande $x$ sort si $W(x)$ est contenu dans l'union des $C$ de $d$ et des demandes plus récentes restées au registre.

**T1 (borne).** *La nouvelle demande entre toujours, et le registre contient au plus trois demandes.*
Chaque demande conservée écrit un attribut que l'union précédente ne contenait pas. L'union grandit donc d'au moins un attribut à chaque demande conservée, et elle en a trois au plus.

**T2 (équivalence).** *Pour chaque attribut, si la dernière demande qui l'annule l'écrit aussi, c'est elle qui le fixe après l'envoi du seul registre, comme après l'envoi de toutes les demandes.*
Cette demande n'est jamais retirée, puisque rien de plus récent n'annule l'attribut, et aucune demande plus récente ne l'écrit. La seule exception est voulue : une extinction annule la luminosité et la couleur sans les écrire. « Rouge, éteindre, allumer », demandés avant le premier envoi, rallument la lampe dans son ancienne couleur.

**T6 (rien de superflu).** *Chaque demande du registre écrit un attribut qu'aucune demande plus récente du registre n'annule.*
L'omettre laisserait cet attribut à un auteur périmé. Une valeur peut se trouver déjà sur la lampe ; la file ne le suppose pas.

## 3. Les messages en retard

Une commande abandonnée sans accusé peut encore arriver à la lampe pendant `D`. Matter n'offre pas de numéro d'ordre que la lampe vérifierait (*[fencing token](https://martin.kleppmann.com/2016/02/08/how-to-do-distributed-locking.html)*) : elle exécute ce qui arrive, dans l'ordre d'arrivée. D'où deux règles :

1. **Une seule commande en vol.** La suivante part après l'accusé ou l'abandon de la précédente.
2. **Répétition de clôture.** Une commande accusée, envoyée avant la fin de vie d'un message abandonné, est répétée une fois cette fin passée. Ce sont des valeurs absolues : la répétition ne change rien si tout allait bien.

Le modèle suit un attribut. Ses pas sont : le temps passe, envoyer, renvoyer, recevoir, accuser, abandonner, arrivée d'un message en retard, arrêt brutal, reprise. Ils se produisent dans n'importe quel ordre.

**T3 (sûreté).** *Dans tout état accessible où la dernière commande envoyée est accusée et où chaque message abandonné d'une autre commande était éteint avant son dernier départ, la lampe porte cette commande.*
La preuve est un invariant conservé par chaque pas. Tant que le dernier départ compte, tout message encore dans le réseau est soit une copie de la même commande, soit connu du service, soit éteint avant ce départ. Un message en retard ne peut donc plus remplacer la valeur.

- **Une répétition suffit :** accusée après l'extinction des messages abandonnés, elle remplit la condition de T3.
- **Elle est nécessaire :** sans elle, pour tout `D` > 0, le scénario « envoyer 1, abandonner 1, envoyer 2, accuser 2, arrivée de 1 » laisse la lampe dans l'état 1.

**Passage à trois attributs.** Les commandes retenues pour la répétition s'accordent sur tout attribut qu'elles partagent : la luminosité et la couleur n'ont chacune qu'un auteur, et une extinction fait oublier ce qui allumait la lampe. L'ordre des répétitions n'importe donc pas. Cet argument est sur papier.

**Une fois exactement est impossible** sur un canal qui perd les accusés : l'émetteur ne distingue pas une commande perdue d'un accusé perdu. La file livre au moins une fois des valeurs absolues, ce qui revient au même pour la lampe.

## 4. Progression

**T4a (jamais bloqué).** *De tout état où le service marche, attendre `D` puis un seul échange réussi mettent la lampe dans l'état voulu, sans risque restant.* Lean.

**T4b (extinction).** *Quand la lampe répond, une extinction aboutit en au plus*
$$T_{\text{essai}} + T_{\text{connexion}} + 2\,(T_{\text{accusé}} + T_{\text{espacement}}),\qquad T_{\text{essai}} = 6\ \text{s}.$$
L'extinction annule tout le registre : elle n'attend que la commande en vol.

- Session vivante : l'accusé arrive, l'espacement passe, l'extinction part. Environ 0,4 s au plus avec l'accusé médian de 0,13 s mesuré sur un Pi 3B.
- Session morte, commande en vol : devenue inutile, elle est abandonnée 1 s après son départ. Sa session, muette depuis plus de 0,9 s, est remplacée, et l'extinction part sur la nouvelle.
- Session morte, rien en vol : l'extinction elle-même essuie le silence de 6 s, puis repart sur une session neuve.

La connexion a pris jusqu'à 15 s sur un Pi 3B ; c'est elle qui domine dans ce cas. Si un changement de couleur est en cours, l'adaptateur Matter le termine d'abord, 2 s au plus : ce temps s'ajoute à la borne.

## 5. Optimalité

On considère des demandes dont chacune remplace les précédentes : un curseur, ou une extinction après n'importe quoi. Un **cycle** τ va d'un départ au suivant possible, soit l'accusé plus l'espacement (0,13 + 0,10 s environ). L'**attente** d'un réglage va de son arrivée au premier départ qui le porte, ou qui en porte un plus récent. Le temps est discret. Une politique en ligne ne connaît que le passé et n'a qu'une commande en vol.

**T5 (optimal au pire cas).**
1. *Avec la file, toute attente est au plus τ − 1, même si les cycles ont des durées variables, toutes d'au plus τ.*
2. *Pour toute politique en ligne, il existe une suite d'arrivées où un réglage attend au moins τ − 1.*

Majoration : à l'arrivée d'un réglage, le cycle en cours a commencé avant lui, donc finit moins d'un cycle après. Le registre n'est alors pas vide, et la file envoie aussitôt la valeur la plus récente.

Minoration, par un adversaire : un premier réglage arrive à l'instant 0. Si la politique le fait attendre τ − 1, c'est fini. Sinon elle l'envoie en $w<\tau-1$, et l'adversaire fait arriver un second réglage en $w+1$. La politique ne pouvait pas le prévoir et ne peut plus rien envoyer avant $w+\tau$ : ce réglage attend τ − 1.

Aucun ordonnanceur, même devin, ne peut envoyer un réglage avant son arrivée. L'attente majore donc aussi le retard sur lui : **moins d'un cycle**.

**Ce que « optimal » ne veut pas dire.** La file n'est pas la meilleure sur chaque suite d'arrivées : une politique qui retarde un envoi par chance peut tomber juste avant le réglage suivant et gagner une fraction de cycle. Le résultat rejoint la littérature sur l'âge de l'information : ne garder que le plus récent réduit l'âge ([Costa, Codreanu et Ephremides](https://arxiv.org/abs/1506.08637)), et servir le plus récent d'abord est optimal ou proche de l'optimum selon la loi du temps de service ([Bedewy, Sun et Shroff](https://arxiv.org/abs/1709.04956)).

**Une seule commande en vol n'est pas un manque.** Envoyer une seconde commande sur le même attribut avant l'accusé ou la fin de vie de la première admet l'exécution « 2 puis 1 ». Une file plus rapide par ce moyen violerait T3.

## 6. Réglages différents en même temps

Une demande qui n'est pas remplacée attend la commande en vol et au plus deux demandes plus anciennes. Le pire cas est donc d'environ trois cycles si chacune ne contient qu'une commande, et non un. T5 ne dit pas que cet ordre est optimal.

## 7. Du modèle au code

| Modèle | Code |
|---|---|
| $W$, $C$ | `LightCommand::writes`, `claims` ; test `a_command_claims_at_least_what_it_writes` |
| Registre | `replaced_by`, `admit` |
| Abandon sans renvoi | `drop_abandoned`, dans [`vendor/matter-controller`](../vendor/matter-controller/LOCALUX.md) |
| Messages à craindre, répétition | `Doubt`, `risks`, `closing`, `repeat` |
| `D` | `QueueConfig::drain` |

`crates/localux-server/tests/queue_model.rs` exécute la vraie file, en temps virtuel, sur un réseau simulé qui perd, retarde et double les messages, avec coupures radio, lampe redémarrée, clients déconnectés, scènes et arrêts brutaux. Il contrôle T1 à T5 à chaque tirage.

| Campagne du 2027-01-01 | Tirages | Résultat |
|---|---|---|
| File actuelle | 160 000 | 244 589 états finaux vérifiés, **aucun périmé** |
| Témoin : sans répétition de clôture | 2 000 | 27 tirages en défaut |
| Témoin : bibliothèque Matter d'origine | 2 000 | 179 tirages en défaut |

T4b est essayé sur 200 tirages. Pour T5, l'attente la plus longue sur 200 tirages atteint la borne à 10 ms près, sans la dépasser.

## 8. Limites

- **Pannes simulées seulement.** Sur les vraies lampes, les commandes isolées, les rafales et la demande en retard ont été essayées ([mesures](NETWORK-COMMANDS.md#mesures)), pas encore une perte de message. L'essai prévu : couper le courant d'une lampe allumée, la régler puis l'éteindre depuis le téléphone, et rétablir le courant.
- **Lien avec le code.** Il repose sur des essais. Une erreur absente des tirages reste possible.
- **H2 n'est pas mesurée.** Si un message vivait plus de 5 s, T3 ne tiendrait plus ; il suffirait d'augmenter `drain` et `RestartSec`.
- **Équité.** Si les trois attributs étaient modifiés sans arrêt, plus vite qu'un cycle et dans un ordre défavorable, l'un pourrait attendre la fin de la rafale.
- **Luminosité mémorisée.** Après une extinction, un message en retard peut changer la luminosité que la lampe garde en mémoire. Elle reste éteinte.
- **Validité.** Les 30 s d'une demande comptent depuis son admission par le serveur, pas depuis le geste.
- **Hors modèle :** une autre télécommande ou une autre passerelle qui agit sur la lampe, et le changement de couleur que l'adaptateur Matter fait avant une extinction.

## 9. Vérifier

```bash
lean -DwarningAsError=true docs/preuve/File.lean          # Lean 4.37.1
cargo test -p localux-server --test queue_model
LOCALUX_SEEDS=160000 cargo test --release -p localux-server --test queue_model -- --nocapture
```
