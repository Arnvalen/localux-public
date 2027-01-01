# Copie modifiée de `matter-controller` 0.18.3

Source : paquet `matter-controller` 0.18.3 de crates.io (dépôt [phunapps/matter-rust](https://github.com/phunapps/matter-rust), licence Apache-2.0, texte dans `LICENSE-APACHE`). Seul `src/actor.rs` est modifié ; chaque ajout y porte la mention « Localux patch ». `Cargo.toml` à la racine du dépôt impose cette copie par `[patch.crates-io]`.

## Défaut corrigé

Quand l'appelant abandonne une commande (délai dépassé, ou commande plus récente), la version 0.18.3 continue de la porter : elle la retransmet, puis l'envoie **une seconde fois sur une session neuve** si la première ne répondait plus. Un ancien ordre peut alors s'exécuter après le nouveau : la lampe se rallume après une extinction. Théorie dans `docs/THEORIE-FILE.md`.

## Changements

1. Une demande dont l'appelant est parti (canal de réponse fermé) n'est plus envoyée, retransmise ni renvoyée (`is_abandoned`, `command_is_abandoned`, `drop_abandoned`). Les abonnements ne sont pas concernés.
2. Une demande abandonnée sans accusé au bout de 900 ms rend sa session suspecte : la suivante en ouvre une neuve tout de suite, au lieu d'attendre la fin des retransmissions (22 s et plus).
3. Trois tests, dans `actor.rs` : `an_abandoned_invoke_is_not_resent_after_a_newer_one`, `an_abandoned_invoke_is_neither_retransmitted_nor_sent_late`, `an_unacknowledged_abandoned_invoke_makes_its_session_suspect`.

Suite de la bibliothèque le 2027-01-01 : 417 tests réussis, 1 échec. Cet échec (`from_dirs_skips_non_der_files`) existe aussi sur l'original : son fichier d'essai manque dans le paquet publié.

## Mettre à jour ou supprimer la copie

- **Nouvelle version amont :** remplacer le dossier, reporter les passages « Localux patch », relancer les trois tests et `cargo test -p localux-server --test queue_model`.
- **Correction intégrée en amont :** supprimer ce dossier et la section `[patch.crates-io]`. Elle n'a pas encore été proposée au projet.
